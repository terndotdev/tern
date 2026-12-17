use gpui_kit::App;
use tern_l10n::Locale;

/// The New threads section's text in the language the window shows.
pub fn text(cx: &App) -> &'static Text {
    match tern_ui::text::locale(cx) {
        Locale::English => &EN,
        Locale::Korean => &KO,
    }
}

macro_rules! strings {
    ($($field:ident: $en:literal, $ko:literal;)*) => {
        /// The New threads section's text, in English and Korean.
        pub struct Text {
            $(pub $field: &'static str,)*
        }
        const EN: Text = Text { $($field: $en,)* };
        const KO: Text = Text { $($field: $ko,)* };
    };
}

strings! {
    title: "New threads", "새 스레드";
    project_menu: "New Thread Defaults…", "새 스레드 기본값…";
    project_title: "Project new-thread defaults", "프로젝트 새 스레드 기본값";
    project_help: "Choose how new threads start in this project.", "이 프로젝트에서 새 스레드를 시작할 때 적용할 기본값이에요.";
    project_model_help: "Choose a model and its options for new threads in this project.", "이 프로젝트에서 새 스레드에 사용할 모델과 옵션을 정해요.";
    project_missing: "This project is unavailable on the active server.", "현재 서버에서 이 프로젝트를 찾을 수 없어요.";
    project_source: "This project", "이 프로젝트";
    global_source: "Global settings", "전역 설정";
    inherit: "Use global setting", "전역 설정 사용";
    help: "Choose how new threads start on the active server.", "현재 서버에서 새 스레드를 시작할 때 적용할 기본값을 설정해요.";
    keywords: "default model fallback reasoning effort fast permissions workspace folder worktree agent enforce", "기본 모델 대체 모델 추론 속도 빠른 모드 권한 작업 공간 폴더 워크트리 에이전트 강제";
    server: "Server", "서버";
    connect: "Connect to a server to set new-thread defaults.", "서버에 연결하면 새 스레드 기본값을 설정할 수 있어요.";
    model: "Model", "모델";
    model_help: "Automatic follows the project’s model or a recent thread.", "‘자동’은 프로젝트의 모델이나 최근 스레드의 모델을 사용해요.";
    fallback: "Fallback model", "대체 모델";
    fallback_help: "Used when the first model is unavailable, signed out, or out of usage.", "첫 모델을 쓸 수 없거나 에이전트가 로그아웃됐거나 사용 한도에 도달하면 이 모델을 사용해요.";
    workspace: "Workspace", "작업 공간";
    workspace_help: "Choose where new threads work. A project without Git uses its folder.", "새 스레드가 작업할 위치를 정해요. Git을 쓰지 않는 프로젝트는 기존 폴더에서 시작해요.";
    permissions: "Permissions", "권한";
    permissions_help: "Automatic follows a recent thread’s permissions. You can change them in the composer.", "‘자동’은 최근 스레드의 권한을 사용해요. 입력창에서 스레드별로 바꿀 수 있어요.";
    enforce_for_agents: "Use for agent threads", "에이전트 스레드에도 적용";
    enforce_for_agents_help: "Threads that agents start use the ‘Model’ above even when the agent picks another. Their permissions stay within the agent’s own.", "에이전트가 다른 모델을 골라도 에이전트가 시작한 스레드는 위의 ‘모델’을 사용해요. 권한은 시작한 에이전트의 권한을 넘지 않아요.";
    automatic: "Automatic", "자동";
    folder: "Project folder", "프로젝트 폴더";
    worktree: "New worktree", "새 워크트리";
    reset: "Reset to automatic", "자동으로 재설정";
    missing: "Unavailable on this server", "이 서버에서 지원하지 않아요";
    unavailable_model: "Model unavailable", "사용할 수 없는 모델";
    unknown_value: "Unsupported saved value", "지원하지 않는 저장값";
    save_failed: "Default not saved. Check the server connection and try again.", "기본값을 저장하지 못했어요. 서버 연결을 확인하고 다시 시도하세요.";
    unsupported_launch_permissions: "This agent can’t run with the selected permissions. Choose a supported permission mode.", "이 에이전트는 선택한 권한으로 실행할 수 없어요. 지원하는 권한을 선택하세요.";
    fast: "Fast", "빠르게";
    standard: "Standard", "표준";
}
