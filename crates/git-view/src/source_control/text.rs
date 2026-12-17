use gpui_kit::App;
use tern_l10n::Locale;

/// The Source Control section's text in the language the window shows.
pub fn text(cx: &App) -> &'static Text {
    match tern_ui::text::locale(cx) {
        Locale::English => &EN,
        Locale::Korean => &KO,
    }
}

macro_rules! strings {
    ($($field:ident: $en:literal, $ko:literal;)*) => {
        /// The Source Control section's text, in English and Korean.
        pub struct Text {
            $(pub $field: &'static str,)*
        }
        const EN: Text = Text { $($field: $en,)* };
        const KO: Text = Text { $($field: $ko,)* };
    };
}

strings! {
    title: "Source Control", "소스 관리";
    help: "Manage GitHub credentials and how tern writes commits and pull requests on this server.", "이 서버에서 GitHub에 연결하고 커밋 메시지와 풀 리퀘스트의 작성 방식을 설정해요.";
    keywords: "git github gh account PAT token enterprise host app oauth commits PR writer model templates", "git github gh 계정 로그인 토큰 엔터프라이즈 호스트 앱 커밋 풀 리퀘스트 모델 템플릿";
    connect: "Connect to a server to manage source control.", "서버에 연결하면 소스 관리를 설정할 수 있어요.";
    version_control: "Version control", "버전 관리";
    providers: "Source control providers", "소스 관리 서비스";
    scan: "Rescan", "다시 확인";
    scanning: "Checking the server…", "서버를 확인하고 있어요…";
    discovery_error: "Could not check Git or GitHub CLI on this server.", "서버에서 Git 또는 GitHub CLI를 확인하지 못했어요.";
    missing: "Not installed on this server", "이 서버에 설치되어 있지 않아요";
    available: "Available", "사용 가능";
    unknown: "Could not check sign-in", "로그인 상태를 확인하지 못했어요";
    signed_in: "Signed in", "로그인됨";
    signed_out: "Signed out", "로그아웃됨";
    cli_help: "Run `gh auth login` on the server, then rescan to choose an account.", "서버에서 `gh auth login`을 실행한 뒤 다시 확인하면 계정을 선택할 수 있어요.";
    hosts: "GitHub hosts", "GitHub 호스트";
    host: "Host", "호스트";
    add_host: "Add host", "호스트 추가";
    host_help: "Choose a host to manage its account and token.", "호스트를 선택하면 계정과 토큰을 관리할 수 있어요.";
    invalid_host: "Enter a hostname such as github.example.com.", "github.example.com처럼 호스트 이름을 입력하세요.";
    use_host: "Use this host", "이 호스트 사용";
    use_host_help: "Allow tern to use credentials for this GitHub host.", "이 GitHub 호스트에 연결할 때 저장된 인증 정보를 사용해요.";
    account: "GitHub CLI account", "GitHub CLI 계정";
    account_help: "Choose a login for this host. A saved token or GitHub App sign-in can take precedence.", "이 호스트에서 쓸 계정을 선택하세요. 저장한 토큰이나 GitHub 앱 로그인 정보가 먼저 쓰일 수 있어요.";
    account_default: "CLI default", "CLI 기본 계정";
    account_current: "active", "사용 중";
    account_failed: "sign-in expired or invalid", "로그인 만료 또는 오류";
    app: "GitHub App sign-in", "GitHub 앱 로그인";
    app_setup: "The server needs a GitHub App client ID to offer sign-in.", "GitHub 앱으로 로그인하려면 서버에 앱 클라이언트 ID를 설정하세요.";
    app_help: "Authorize the GitHub App to use your account.", "GitHub 계정에 앱의 접근을 허용하세요.";
    app_signed_in: "This server has a saved GitHub App sign-in for github.com.", "이 서버에 github.com의 GitHub 앱 로그인 정보가 저장되어 있어요.";
    app_wait: "Enter this code on GitHub to finish signing in.", "GitHub에서 이 코드를 입력하면 로그인이 완료돼요.";
    app_open: "Open GitHub", "GitHub 열기";
    app_sign_in: "Sign in with GitHub", "GitHub로 로그인";
    app_sign_out: "Sign out", "로그아웃";
    app_starting: "Starting sign-in…", "로그인을 시작하고 있어요…";
    app_failed: "GitHub App sign-in failed. Try again.", "GitHub 앱으로 로그인하지 못했어요. 다시 시도하세요.";
    app_cancel_failed: "Could not cancel GitHub App sign-in. Try again.", "GitHub 앱 로그인을 취소하지 못했어요. 다시 시도하세요.";
    copy_code: "Copy code", "코드 복사";
    cancel: "Cancel", "취소";
    token: "Personal access token", "개인용 액세스 토큰";
    token_help: "Save a token with access to contents and pull requests on this host.", "이 호스트의 저장소 콘텐츠와 풀 리퀘스트에 접근할 수 있는 토큰을 저장하세요.";
    token_saved: "A token is saved. Enter a new one to replace it.", "토큰이 저장되어 있어요. 새 토큰을 입력하면 바꿀 수 있어요.";
    token_placeholder: "New token", "새 토큰";
    remove: "Remove", "삭제";
    save: "Save", "저장";
    save_failed: "Could not save source control settings. Check the value and your server permissions.", "소스 관리 설정을 저장하지 못했어요. 입력한 값과 서버 권한을 확인하세요.";
    writing: "Commits & pull requests", "커밋과 풀 리퀘스트";
    style: "Writing style", "작성 방식";
    style_help: "Choose how generated commit messages and pull requests are written.", "생성할 커밋 메시지와 풀 리퀘스트의 작성 방식을 선택하세요.";
    repository: "Match repository", "저장소 스타일 따르기";
    conventional: "Conventional Commits", "Conventional Commits";
    custom: "Custom instructions", "직접 작성";
    instructions: "Commit and pull request instructions", "커밋과 풀 리퀘스트 작성 지침";
    templates: "Follow pull request templates", "풀 리퀘스트 템플릿 따르기";
    templates_help: "Use the repository's pull request template when it has one.", "저장소에 풀 리퀘스트 템플릿이 있으면 사용해요.";
    model: "Writer model", "작성 모델";
    model_help: "Choose a model for Git writing or use the server's text generation model.", "Git 작성에 사용할 모델을 선택하세요. 서버의 기본 텍스트 생성 모델을 쓸 수도 있어요.";
    model_default: "Text generation default", "기본 텍스트 생성 모델";
}
