//! The providers' text, in English and Korean: the AI services settings,
//! the Claude accounts, a thread's mode controls, and the notice above the
//! composer when its provider cannot run. `docs/l10n.md` governs how it reads.

mod local_acp;
pub use local_acp::LocalAcp;

use gpui_kit::App;
use tern_core::usage_pace::Standing;
use tern_l10n::{Locale, by_platform, mac_or};
use tern_providers::shell::Shell;
use tern_providers_interface::provider_status::NoticeKind;

/// The providers' text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// The providers' text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

/// The name of a model option, such as its reasoning effort. The server names
/// options in English; known ones get the user's language, the rest keep the
/// server's name.
pub fn option_name(cx: &App, id: &str, label: &str) -> String {
    let korean = match (tern_ui::text::locale(cx), id) {
        (Locale::Korean, "effort" | "reasoningEffort") => Some("추론 강도"),
        (Locale::Korean, "serviceTier") => Some("처리 속도"),
        (Locale::Korean, "fastMode") => Some("빠른 모드"),
        (Locale::Korean, "thinking") => Some("생각하기"),
        _ => None,
    };
    korean.map_or_else(|| label.to_owned(), str::to_owned)
}

/// The name of one choice of a model option, as [`option_name`] does for the
/// option.
pub fn choice_name(cx: &App, option: &str, id: &str, label: &str) -> String {
    choice_name_in(tern_ui::text::locale(cx), option, id, label)
}

pub fn choice_name_in(locale: Locale, option: &str, id: &str, label: &str) -> String {
    let korean = match (locale, option, id) {
        (Locale::Korean, "effort" | "reasoningEffort", choice) => match choice {
            "default" => Some("기본"),
            "none" => Some("없음"),
            "minimal" => Some("최소"),
            "low" => Some("낮음"),
            "medium" => Some("보통"),
            "high" => Some("높음"),
            "xhigh" => Some("매우 높음"),
            "max" => Some("최대"),
            _ => None,
        },
        (Locale::Korean, "serviceTier", "default") => Some("표준"),
        _ => None,
    };
    korean.map_or_else(|| label.to_owned(), str::to_owned)
}

pub struct Text {
    pub local_acp: LocalAcp,
    /// What the notice above the composer says is wrong with its provider.
    pub provider_notice_title: fn(NoticeKind, &str) -> String,
    /// What to do about it, when the server gives no reason of its own.
    pub provider_notice_hint: fn(NoticeKind, &str) -> String,
    pub refresh_providers: &'static str,
    /// The tooltip of the permission mode in the model picker's bar.
    pub permissions_mode: fn(&str) -> String,
    pub plan_tooltip: &'static str,
    pub providers: ProviderStrings,
    pub accounts: &'static AccountStrings,
    pub comparison: &'static UsageComparison,
    pub model_picker: &'static ModelPickerStrings,
    pub account_switch: &'static AccountSwitchStrings,
    pub limits: &'static LimitsStrings,
    /// Words other features show too.
    pub cancel: &'static str,
    pub remove: &'static str,
    pub choose_ellipsis: &'static str,
    pub reset_to_automatic: &'static str,
    /// The label of how often the server checks its agents, what it does, and
    /// words it is also found by.
    pub setting_check_every: [&'static str; 3],
    /// The same of when an agent with nothing to do is stopped.
    pub setting_stop_idle: [&'static str; 3],
    pub setting_stop_failing_claude: [&'static str; 3],
    pub setting_stop_silent_antigravity: [&'static str; 3],
    /// Under the last one where Antigravity has more than one account.
    pub holds_for_every_account: &'static str,
    /// And of when a conversation says that its agent does not respond.
    pub setting_say_no_response: [&'static str; 3],
    /// What they count, for one and for more.
    pub minutes: [&'static str; 2],
    /// What a path field shows while tern finds the binary itself.
    pub automatic: &'static str,
}

pub struct UsageComparison {
    pub title: &'static str,
    pub help: &'static str,
    pub empty: &'static str,
    pub cached: &'static str,
    pub checked: fn(&str) -> String,
    pub check_unknown: &'static str,
    pub needs_access: &'static str,
    pub unsupported: &'static str,
    pub unavailable: &'static str,
    pub missing: &'static str,
}

/// The providers section of the settings: a card per AI service, its
/// sign-in, runtime, models and binary path.
pub struct ProviderStrings {
    pub section: &'static str,
    pub section_help: &'static str,
    pub keywords: &'static str,
    pub loading: &'static str,
    pub disconnected: &'static str,
    pub refresh: &'static str,
    pub enabled: &'static str,
    pub maker_codex: &'static str,
    pub maker_claude: &'static str,
    pub maker_google: &'static str,
    pub via_acp: &'static str,
    pub acp_runtime_missing: &'static str,
    pub acp_auth_failed: &'static str,
    pub google_unchecked: &'static str,
    pub google_version_required: &'static str,
    pub google_profile_missing: &'static str,
    pub google_sign_in_expired: &'static str,
    pub google_sign_in_failed: &'static str,
    pub google_sign_in_not_found: &'static str,
    pub google_sign_in_cancelled: &'static str,
    pub status_checking: &'static str,
    pub status_disabled: &'static str,
    pub status_not_installed: &'static str,
    pub status_signed_out: &'static str,
    pub status_unchecked: &'static str,
    pub status_attention: &'static str,
    pub status_unavailable: &'static str,
    pub status_signed_in: &'static str,
    pub status_available: &'static str,
    pub custom_endpoint: &'static str,
    pub checking_detail: &'static str,
    pub attention_detail: &'static str,
    pub unavailable_detail: &'static str,
    pub not_installed_detail: &'static str,
    pub old_server: &'static str,
    /// The row that says who a provider is signed in to.
    pub sign_in_status: &'static str,
    pub codex_workspace_unavailable: &'static str,
    pub codex_identity_unverified: &'static str,
    pub codex_changed: &'static str,
    pub active_registration: &'static str,
    pub use_registration: &'static str,
    pub manage_registration_usage: &'static str,
    pub registration_usage_help: &'static str,
    pub registration_needs_login: &'static str,
    pub signed_in_as: fn(&str) -> String,
    pub signed_in: &'static str,
    pub starting: &'static str,
    pub verifying: &'static str,
    pub finish_in_browser: &'static str,
    pub enter_code: &'static str,
    pub finish_in_terminal: &'static str,
    pub enter_credentials: &'static str,
    pub paste_code: &'static str,
    pub google_code: &'static str,
    pub submit_credentials: &'static str,
    pub sign_in_here: &'static str,
    pub sign_in_own_agy: &'static str,
    pub sign_in_with_cli: fn(&str) -> String,
    pub sign_in_in_app: &'static str,
    pub sign_in_unknown: &'static str,
    pub external_setup: &'static str,
    pub sign_in: &'static str,
    pub retry_sign_in: &'static str,
    pub change_account: &'static str,
    pub open_browser: &'static str,
    pub copy_link: &'static str,
    pub sign_out: &'static str,
    pub sign_out_title: fn(&str) -> String,
    pub sign_out_body: &'static str,
    pub run_login: &'static str,
    pub terminal_failed: &'static str,
    pub open_guide: &'static str,
    pub terminal_placeholder: &'static str,
    pub setup_failed: &'static str,
    pub runtime: &'static str,
    pub runtime_help: &'static str,
    pub runtime_checking: &'static str,
    pub downloading: fn(f64, Option<f64>) -> String,
    pub extracting: &'static str,
    pub verifying_download: &'static str,
    pub installed: &'static str,
    pub using_local: fn(Option<&str>) -> String,
    pub managed_copy: fn(Option<&str>) -> String,
    pub custom_unavailable: &'static str,
    pub custom_unchecked: &'static str,
    pub download_size: fn(u64) -> String,
    pub not_installed: &'static str,
    pub cannot_install: &'static str,
    pub install: &'static str,
    pub update: &'static str,
    pub reinstall: &'static str,
    pub retry_install: &'static str,
    pub install_managed: &'static str,
    pub remove_runtime: &'static str,
    pub remove_runtime_title: &'static str,
    pub remove_runtime_body: &'static str,
    pub claude_cli_missing: &'static str,
    /// With the path the user set.
    pub claude_cli_missing_at: fn(&str) -> String,
    pub claude_code_install_consent: fn(Option<&str>) -> String,
    pub copy_install_command: &'static str,
    pub claude_code_installing: &'static str,
    pub claude_code_looking: &'static str,
    /// The installer left no `claude`, and how to install it by hand on a
    /// server whose commands this shell runs.
    pub claude_code_not_found: fn(Shell) -> &'static str,
    pub check_again: &'static str,
    pub claude_cli_fix_path: &'static str,
    pub claude_sdk: &'static str,
    pub claude_sdk_help: &'static str,
    pub claude_sdk_checking: &'static str,
    pub claude_sdk_local: fn(Option<&str>) -> String,
    pub claude_sdk_installed: fn(Option<&str>) -> String,
    /// What installing the SDK downloads, from where, onto which computer:
    /// this Mac when the server is `None`, else the named server's.
    pub claude_sdk_consent: fn(Option<&str>, Option<&str>) -> String,
    pub claude_sdk_terms: &'static str,
    pub claude_sdk_terms_link: &'static str,
    pub claude_sdk_missing: &'static str,
    pub claude_sdk_unreachable: &'static str,
    pub claude_sdk_checksum: &'static str,
    pub claude_sdk_disk_full: &'static str,
    pub claude_sdk_remove: &'static str,
    pub claude_sdk_remove_title: &'static str,
    pub claude_sdk_remove_body: &'static str,
    pub claude_sdk_install_title: &'static str,
    pub claude_sdk_install_then_send: &'static str,
    pub claude_sdk_send_waits: &'static str,
    pub codex_mode: &'static str,
    pub codex_mode_help: &'static str,
    pub codex_mode_existing: &'static str,
    pub codex_mode_managed: &'static str,
    pub google_mode: &'static str,
    pub google_mode_help: &'static str,
    pub google_mode_existing: &'static str,
    pub google_mode_managed: &'static str,
    pub models: &'static str,
    pub model_count: fn(usize) -> String,
    pub no_models: &'static str,
    pub show_models: &'static str,
    pub hide_models: &'static str,
    pub default_model: &'static str,
    pub binary_path: &'static str,
    pub binary_path_help: fn(&str) -> String,
    pub runtime_path_help: &'static str,
    pub path_found_auto: fn(Option<&str>) -> String,
    pub path_not_found_auto: &'static str,
    pub path_runs: fn(&str, Option<&str>) -> String,
    pub path_not_absolute: &'static str,
    pub path_missing: fn(&str) -> String,
    pub path_folder: fn(&str) -> String,
    pub path_not_executable: fn(&str) -> String,
    pub path_server_failed: fn(&str) -> String,
    pub path_unchecked: &'static str,
    pub choose_binary: fn(&str) -> String,
    pub google_not_added: &'static str,
    pub add_google: &'static str,
    pub add_google_title: &'static str,
    pub add_google_body: &'static str,
    pub add: &'static str,
    pub remove_google: &'static str,
    pub remove_google_title: &'static str,
    pub remove_google_body: &'static str,
    pub picker_title: &'static str,
    pub picker_body: &'static str,
    pub picker_other: &'static str,
    pub picker_remove: &'static str,
    pub picker_continue: &'static str,
    pub reorder_account: &'static str,
    pub account_order_failed: &'static str,
    pub account_page_title: fn(&str) -> String,
    pub back_to_providers: &'static str,
    pub status_disconnected: &'static str,
    pub accounts_count: fn(usize) -> String,
    pub other_accounts_codex: &'static str,
    pub other_accounts_google: &'static str,
    pub add_account: &'static str,
    pub shadow_mode: &'static str,
    pub shadow_intro: &'static str,
    pub shadow_local: &'static str,
    pub shadow_remote: &'static str,
    pub shadow_copy: &'static str,
    pub shadow_check: &'static str,
    pub shadow_failed: &'static str,
    pub shadow_unverified: &'static str,
    pub shadow_expired: &'static str,
    pub shadow_name: &'static str,
    pub add_codex_title: &'static str,
    pub add_codex_body: &'static str,
    pub add_google_account_title: &'static str,
    pub add_google_account_body: &'static str,
    pub account_name: &'static str,
    pub account_name_help: &'static str,
    pub account_name_placeholder: &'static str,
    pub account_name_default: &'static str,
    pub several_accounts_note: fn(&str) -> String,
    pub adding_account: &'static str,
    pub continue_label: &'static str,
    pub finish_later: &'static str,
    pub preparing_account: &'static str,
    pub remove_account: &'static str,
    pub remove_account_title: fn(&str) -> String,
    pub remove_google_account_body: &'static str,
    pub remove_account_body: &'static str,
}

static EN: Text = Text {
    local_acp: local_acp::EN,
    provider_notice_title: |kind, provider| match kind {
        NoticeKind::SignedOut => format!("{provider} is signed out"),
        NoticeKind::NotInstalled => format!("{provider} is not installed"),
        NoticeKind::Unavailable => format!("{provider} is unavailable"),
        NoticeKind::Limited => format!("{provider} has limited availability"),
        NoticeKind::NoneReady => "No AI service is ready".to_owned(),
    },
    provider_notice_hint: |kind, provider| match kind {
        NoticeKind::SignedOut => {
            format!("Sign in with the {provider} CLI on the server's computer, then refresh.")
        }
        NoticeKind::NotInstalled => {
            format!("Install the {provider} CLI on the server's computer, then refresh.")
        }
        NoticeKind::Unavailable => {
            format!("Check {provider} on the server's computer, then refresh.")
        }
        NoticeKind::Limited => "Messages can still be sent.".to_owned(),
        NoticeKind::NoneReady => {
            "Sign in to an AI service with its CLI on the server's computer, then refresh."
                .to_owned()
        }
    },
    refresh_providers: "Refresh",
    permissions_mode: |mode| format!("Permissions: {mode}"),
    plan_tooltip: "Plan before acting",
    providers: ProviderStrings {
        section: "Providers",
        section_help: "Connect agents and manage their accounts and launch settings",
        keywords: "provider providers agent agents ai codex openai chatgpt claude anthropic google gemini antigravity agy acp sign in login account install runtime binary path model",
        loading: "Loading providers…",
        disconnected: "Connect to a server to set up providers.",
        refresh: "Refresh",
        enabled: "Use for new threads",
        maker_codex: "OpenAI",
        maker_claude: "Anthropic",
        maker_google: "Google",
        via_acp: "Connects over ACP",
        acp_runtime_missing: "Antigravity ACP runtime is not installed. Install it here or set a custom ACP executable path. The Antigravity app, IDE and CLI are separate installations.",
        acp_auth_failed: "The ACP agent could not complete authentication.",
        google_unchecked: "Antigravity is installed. Google account access is not checked yet.",
        google_version_required: "Managed Google sign-in needs a supported Antigravity CLI version (1.5.30 or newer). Update Antigravity and try again.",
        google_profile_missing: "No usable Google sign-in was found in this profile. Sign in again from this instance in provider settings.",
        google_sign_in_expired: "Google sign-in expired. Start sign-in again.",
        google_sign_in_failed: "Google sign-in did not finish. Start sign-in again.",
        google_sign_in_not_found: "agy signed in, but tern could not find where it keeps the sign-in. Set ‘Run with’ to ‘Managed Runtime’, then sign in again.",
        google_sign_in_cancelled: "Google sign-in was cancelled.",
        status_checking: "Checking…",
        status_disabled: "Off",
        status_not_installed: "Not found",
        status_signed_out: "Not signed in",
        status_unchecked: "Sign-in not checked",
        status_attention: "Needs attention",
        status_unavailable: "Unavailable",
        status_signed_in: "Signed in",
        status_available: "Available",
        custom_endpoint: "Custom API endpoint",
        checking_detail: "Waiting for the server to report installation and sign-in.",
        attention_detail: "It is installed, but the server could not fully check it.",
        unavailable_detail: "It failed its startup checks.",
        not_installed_detail: "The server did not find its CLI on PATH.",
        old_server: "Update the server to set this provider up here.",
        sign_in_status: "Sign-in status",
        codex_workspace_unavailable: "Could not access this ChatGPT workspace. Check its sharing permission and try again.",
        codex_identity_unverified: "Could not verify this ChatGPT account and workspace. Sign in again.",
        codex_changed: "The ChatGPT connection changed. Choose the account again.",
        active_registration: "In use",
        use_registration: "Use account",
        manage_registration_usage: "Manage usage",
        registration_usage_help: "To see usage, sign in to the corresponding ChatGPT account in your browser.",
        registration_needs_login: "Sign in again",
        signed_in_as: |email| format!("Signed in as {email}."),
        signed_in: "Signed in.",
        starting: "Starting sign-in…",
        verifying: "Checking your account…",
        finish_in_browser: "Finish signing in in your browser.",
        enter_code: "Enter this code on the sign-in page:",
        finish_in_terminal: "Finish signing in in the terminal below.",
        enter_credentials: "Enter the credentials the provider asks for.",
        paste_code: "Open the sign-in page, then paste the code it gives you below.",
        google_code: "Code from the Antigravity page",
        submit_credentials: "Continue",
        sign_in_here: "Sign in on the server's computer.",
        sign_in_own_agy: "This signs in your own agy CLI. The terminal uses the same sign-in.",
        sign_in_with_cli: |command| format!("Run `{command}` in a terminal, then refresh."),
        sign_in_in_app: "Signing in opens the browser.",
        sign_in_unknown: "The server did not check the sign-in.",
        external_setup: "It cannot sign in here. Follow its guide.",
        sign_in: "Sign In",
        retry_sign_in: "Sign In Again",
        change_account: "Change Account",
        open_browser: "Open Browser",
        copy_link: "Copy Sign-In Link",
        sign_out: "Sign Out",
        sign_out_title: |name| format!("Sign out of {name}?"),
        sign_out_body: "Running threads that use this sign-in stop. Thread history is kept.",
        run_login: "Sign In in Terminal",
        terminal_failed: "Terminal sign-in did not finish.",
        open_guide: "Open Guide",
        terminal_placeholder: mac_or("Type here and press Return", "Type here and press Enter"),
        setup_failed: "Setup failed. Try again.",
        runtime: "Runtime",
        runtime_help: "The copy the server installs and runs.",
        runtime_checking: "Checking the runtime…",
        downloading: |done, total| match total {
            Some(total) => format!("Downloading {done:.1} of {total:.1} MB…"),
            None => format!("Downloading {done:.1} MB…"),
        },
        extracting: "Extracting…",
        verifying_download: "Checking the download…",
        installed: "Installed.",
        using_local: |version| match version {
            Some(version) => format!("Uses the Codex installed on this computer. {version}"),
            None => "Uses the Codex installed on this computer.".to_owned(),
        },
        managed_copy: |version| match version {
            Some(version) => format!("The server manages its own copy. {version}"),
            None => "The server manages its own copy.".to_owned(),
        },
        custom_unavailable: "The path set below does not run.",
        custom_unchecked: "The path set below is checked once this is on.",
        download_size: |size| format!("Not installed. A {size} MB download."),
        not_installed: "Not installed.",
        cannot_install: "This server cannot install it. Set a path below.",
        install: "Install",
        update: "Update",
        reinstall: "Reinstall",
        retry_install: "Try Again",
        install_managed: "Install Server Copy",
        remove_runtime: "Remove Downloaded Runtime",
        remove_runtime_title: "Remove the downloaded runtime?",
        remove_runtime_body: "Sign-ins and thread history are kept.",
        claude_cli_missing: "Claude Code was not found. The Claude Agent SDK does not include it. Install it below, or set its path.",
        claude_cli_missing_at: |path| {
            format!(
                "Claude Code was not found at `{path}`. Correct the path below, or clear it to look on PATH."
            )
        },
        claude_code_install_consent: |server| {
            let place = match server {
                Some(server) => format!("{server}'s computer"),
                None => "this computer".to_owned(),
            };
            format!(
                "Claude Code signs in, so install it first. Installing opens a terminal on {place} and runs Anthropic's official installer from claude.ai."
            )
        },
        copy_install_command: "Copy Command",
        claude_code_installing: "Installing Claude Code in the terminal below. When it finishes, tern looks for it again.",
        claude_code_looking: "Looking for Claude Code…",
        claude_code_not_found: |shell| match shell {
            Shell::Posix => {
                "The installer ended, but Claude Code was still not found. Check the terminal for what went wrong, then try again. Or install it yourself: with Homebrew, run `brew install --cask claude-code`."
            }
            Shell::PowerShell => {
                "The installer ended, but Claude Code was still not found. Check the terminal for what went wrong, then try again. Or install it yourself: with WinGet, run `winget install Anthropic.ClaudeCode`."
            }
        },
        check_again: "Check Again",
        claude_cli_fix_path: "Claude Code signs in, so correct its path first.",
        claude_sdk: "Claude Agent SDK",
        claude_sdk_help: "Anthropic's SDK that tern runs Claude Code with. The server installs it when you need it. It does not include Claude Code.",
        claude_sdk_checking: "Checking the SDK…",
        claude_sdk_local: |version| match version {
            Some(version) => format!("Uses the SDK in the Claude adapter's folder. {version}"),
            None => "Uses the SDK in the Claude adapter's folder.".to_owned(),
        },
        claude_sdk_installed: |version| match version {
            Some(version) => format!("Installed. {version}"),
            None => "Installed.".to_owned(),
        },
        claude_sdk_consent: |version, server| {
            let sdk = match version {
                Some(version) => format!("Anthropic's Claude Agent SDK {version}"),
                None => "Anthropic's Claude Agent SDK".to_owned(),
            };
            match server {
                Some(server) => {
                    format!(
                        "Installing downloads {sdk} from the npm registry onto {server}'s computer."
                    )
                }
                None => {
                    let computer = mac_or("this Mac", "this computer");
                    format!("Installing downloads {sdk} from the npm registry onto {computer}.")
                }
            }
        },
        claude_sdk_terms: "Anthropic's Commercial Terms govern its use.",
        claude_sdk_terms_link: "Read the Commercial Terms",
        claude_sdk_missing: "The Claude Agent SDK is not installed. Install it below.",
        claude_sdk_unreachable: "Could not download the Claude Agent SDK from the npm registry. Check the network connection and any proxy settings, then try again.",
        claude_sdk_checksum: "The download did not match the checksum tern expects, so nothing was installed. Try again. If it keeps happening, something on the network is changing the download.",
        claude_sdk_disk_full: "There is not enough free disk space to install the Claude Agent SDK. Free some space, then try again.",
        claude_sdk_remove: "Remove SDK",
        claude_sdk_remove_title: "Remove the Claude Agent SDK?",
        claude_sdk_remove_body: "Claude Code cannot run until it is installed again. Sign-ins and thread history are kept.",
        claude_sdk_install_title: "Install the Claude Agent SDK?",
        claude_sdk_install_then_send: "Claude Code needs it to run. Your message is sent once it is installed.",
        claude_sdk_send_waits: "Install the Claude Agent SDK to send this to Claude Code.",
        codex_mode: "Run with",
        codex_mode_help: "Use your own Codex CLI and its sign-in. Or let the server install a copy that signs in with ChatGPT.",
        codex_mode_existing: "My Codex CLI",
        codex_mode_managed: "ChatGPT Sign-In",
        google_mode: "Run with",
        google_mode_help: "Use your own agy CLI and its Google sign-in. Or let the server manage its own ACP runtime.",
        google_mode_existing: "My agy CLI",
        google_mode_managed: "Managed Runtime",
        models: "Models",
        model_count: |count| {
            if count == 1 {
                "1 model".to_owned()
            } else {
                format!("{count} models")
            }
        },
        no_models: "None listed yet.",
        show_models: "Show Models",
        hide_models: "Hide Models",
        default_model: "Default",
        binary_path: "Binary path",
        binary_path_help: |binary| {
            format!("Leave empty for the server to find `{binary}` on PATH.")
        },
        runtime_path_help: "Leave empty to use the runtime the server installs.",
        path_found_auto: |version| match version {
            Some(version) => format!("Found automatically. {version}"),
            None => "Found automatically.".to_owned(),
        },
        path_not_found_auto: "Not found automatically. Set a path, or install it.",
        path_runs: |path, version| match version {
            Some(version) => format!("Runs {path}. {version}"),
            None => format!("Found {path}."),
        },
        path_not_absolute: by_platform(
            "Use a full path, such as /opt/homebrew/bin/codex.",
            r"Use a full path, such as C:\Tools\codex.exe.",
            "Use a full path, such as /usr/local/bin/codex.",
        ),
        path_missing: |path| format!("Nothing at {path}."),
        path_folder: |path| format!("{path} is a folder."),
        path_not_executable: |path| format!("{path} cannot run."),
        path_server_failed: |reason| format!("The server could not run it: {reason}"),
        path_unchecked: "Checked once it is on.",
        choose_binary: |name| format!("Choose the {name} binary"),
        google_not_added: "Not added yet.",
        add_google: "Add Antigravity",
        add_google_title: "Add Antigravity?",
        add_google_body: "Use your own agy CLI and its Google sign-in, or switch to the server's managed ACP runtime after adding it.",
        add: "Add",
        remove_google: "Remove Antigravity",
        remove_google_title: "Remove Antigravity?",
        remove_google_body: "Its settings are forgotten and it is turned off. The runtime, the sign-in and thread history are kept.",
        picker_title: "Choose a ChatGPT Account",
        picker_body: "On OpenAI, sign in with the account you choose here.",
        picker_other: "Use a different account",
        picker_remove: "Remove Account",
        picker_continue: "Continue with ChatGPT",
        reorder_account: "Drag to reorder or use the Up and Down arrow keys",
        account_order_failed: "Could not save the account order. Try again.",
        account_page_title: |provider| format!("{provider} accounts"),
        back_to_providers: "Back to Providers",
        status_disconnected: "Disconnected",
        accounts_count: |count| match count {
            1 => "1 account".to_owned(),
            _ => format!("{count} accounts"),
        },
        other_accounts_codex: "Add another Codex instance with its own sign-in.",
        other_accounts_google: "Each Google account runs its own Antigravity with its own sign-in. The runtime is shared.",
        add_account: "Add Account",
        shadow_mode: "Separate Codex home",
        shadow_intro: "Create a separate Codex home on this server. You’ll need terminal access to the server to sign in.",
        shadow_local: "In a terminal on this computer, run the command below with the server’s absolute base directory and the ID shown here.",
        shadow_remote: "In a terminal on the remote server, run this command with its absolute base directory and the ID below.",
        shadow_copy: "Copy ID",
        shadow_check: "Check sign-in",
        shadow_failed: "Couldn’t confirm creation. Retry here to avoid creating a second home.",
        shadow_unverified: "Couldn’t verify this sign-in. Check the account and workspace in the server terminal.",
        shadow_expired: "The connection or account changed. Check the account list before trying again.",
        shadow_name: "Use a name of up to 256 bytes without control characters.",
        add_codex_title: "Add ChatGPT account",
        add_codex_body: "Each account has its own Codex instance and sign-in. Choose the other account on the sign-in page.",
        add_google_account_title: "Add Antigravity account",
        add_google_account_body: "This adds a server-managed Antigravity instance with its own profile. Sign in with the other Google account from its card.",
        account_name: "Account name",
        account_name_help: "Shown in the agent list and the model picker.",
        account_name_placeholder: "e.g. Personal or Work",
        account_name_default: "Personal",
        several_accounts_note: |agent| {
            format!(
                "Managing several {agent} accounts is not recommended. It may go against the provider's terms."
            )
        },
        adding_account: "Adding Account…",
        continue_label: "Continue",
        finish_later: "Finish Later",
        preparing_account: "Preparing the account…",
        remove_account: "Remove Account",
        remove_account_title: |name| format!("Remove {name}?"),
        remove_google_account_body: "The server confirms sign-out before deleting this account’s dedicated profile. If sign-out fails, the instance stays in Settings. Thread history is kept.",
        remove_account_body: "Its settings are forgotten and it is turned off. Thread history is kept.",
    },
    accounts: &EN_ACCOUNTS,
    comparison: &UsageComparison {
        title: "Account usage",
        help: "Compare the latest reported limits for saved Claude accounts and agent instances.",
        empty: "Account and instance usage will appear here when available.",
        cached: "Last known",
        checked: |at| format!("Checked {at}"),
        check_unknown: "Check time unknown",
        needs_access: "Usage access is required",
        unsupported: "This account does not report limits",
        unavailable: "Usage could not be read",
        missing: "No usage reading yet",
    },
    model_picker: &EN_MODEL_PICKER,
    account_switch: &EN_ACCOUNT_SWITCH,
    limits: &EN_LIMITS,
    cancel: "Cancel",
    remove: "Remove",
    choose_ellipsis: "Choose…",
    reset_to_automatic: "Reset to Automatic",
    setting_check_every: [
        "Check agents every",
        "Reads sign-ins, models and limits again while you use tern. Less often, limits lag behind. More often, it uses more battery. Up to 60, 5 by default.",
        "refresh interval status usage limit health poll minutes battery",
    ],
    setting_stop_idle: [
        "Stop idle agents",
        "Stops an agent after its turn to free memory. Shorter delays the next reply. Agents that can't resume stay at least 30. 2 by default, up to 240.",
        "automatic release unload quit idle agent process memory ram performance minutes",
    ],
    setting_stop_failing_claude: [
        "Stop failing turns",
        "Stops a turn that only retries or gets no response. Shorter can cut off a slow reply. 10 by default, up to 180.",
        "claude retry error outage api timeout stuck turn minutes",
    ],
    setting_stop_silent_antigravity: [
        "Stop silent turns",
        "Stops a turn that makes no progress and restarts the agent. Shorter can cut off one that thinks for long. 15 by default, up to 180.",
        "antigravity agy timeout hang stuck inactive no response restart minutes",
    ],
    holds_for_every_account: "Applies to every Antigravity account.",
    setting_say_no_response: [
        "Show when an agent isn't responding",
        "Shown in the conversation, for Antigravity and ACP agents. The turn goes on. 2 by default, up to 60.",
        "silent silence notice no answer response stuck acp agy minutes",
    ],
    minutes: ["minute", "minutes"],
    automatic: "Automatic",
};

static KO: Text = Text {
    local_acp: local_acp::KO,
    provider_notice_title: |kind, provider| match kind {
        NoticeKind::SignedOut => format!("{provider} 로그인이 필요해요"),
        NoticeKind::NotInstalled => format!("{provider} CLI가 설치되어 있지 않아요"),
        NoticeKind::Unavailable => format!("{provider}에서 오류가 났어요"),
        NoticeKind::Limited => format!("{provider} 일부 기능이 제한돼요"),
        NoticeKind::NoneReady => "사용할 수 있는 에이전트가 없어요".to_owned(),
    },
    provider_notice_hint: |kind, provider| match kind {
        NoticeKind::SignedOut => {
            format!("서버 컴퓨터에서 {provider} CLI로 로그인한 뒤 새로고침하세요")
        }
        NoticeKind::NotInstalled => {
            format!("서버 컴퓨터에 {provider} CLI를 설치한 뒤 새로고침하세요")
        }
        NoticeKind::Unavailable => {
            format!("서버 컴퓨터에서 {provider} 상태를 확인한 뒤 새로고침하세요")
        }
        NoticeKind::Limited => "메시지는 그대로 보낼 수 있어요".to_owned(),
        NoticeKind::NoneReady => {
            "서버 컴퓨터에서 에이전트 CLI로 로그인한 뒤 새로고침하세요".to_owned()
        }
    },
    refresh_providers: "새로고침",
    permissions_mode: |mode| format!("권한: {mode}"),
    plan_tooltip: "실행 전에 계획 세우기",
    providers: ProviderStrings {
        section: "에이전트",
        section_help: "에이전트를 연결하고 계정과 실행 설정을 관리해요",
        keywords: "에이전트 AI 서비스 프로바이더 코덱스 클로드 구글 제미나이 agy 로그인 계정 설치 런타임 실행 파일 경로 모델",
        loading: "에이전트를 불러오는 중…",
        disconnected: "서버에 연결하면 에이전트를 설정할 수 있어요.",
        refresh: "새로고침",
        enabled: "새 스레드에 사용",
        maker_codex: "OpenAI",
        maker_claude: "Anthropic",
        maker_google: "Google",
        via_acp: "연결 방식 ACP",
        acp_runtime_missing: "Antigravity ACP 런타임이 설치되지 않았어요. 여기서 설치하거나 ACP 실행 파일 경로를 정하세요. Antigravity 앱, IDE, CLI는 따로 설치해야 해요.",
        acp_auth_failed: "ACP 에이전트가 인증을 마치지 못했어요.",
        google_unchecked: "Antigravity를 설치했어요. Google 계정 접근은 아직 확인하지 않았어요.",
        google_version_required: "Google 계정을 따로 관리하려면 Antigravity CLI 1.5.30 이상이 필요해요. Antigravity를 업데이트하고 다시 시도하세요.",
        google_profile_missing: "이 프로필에 Google 로그인 정보가 없어요. 에이전트 설정에서 이 계정으로 다시 로그인하세요.",
        google_sign_in_expired: "Google 로그인 시간이 지났어요. 다시 로그인하세요.",
        google_sign_in_failed: "Google 로그인을 마치지 못했어요. 다시 로그인하세요.",
        google_sign_in_not_found: "로그인했지만 agy가 로그인 정보를 저장한 곳을 찾지 못했어요. ‘실행 방식’을 ‘서버 관리 런타임’으로 바꾼 뒤 다시 로그인하세요.",
        google_sign_in_cancelled: "Google 로그인을 취소했어요.",
        status_checking: "확인 중…",
        status_disabled: "꺼짐",
        status_not_installed: "찾을 수 없음",
        status_signed_out: "로그인 안 됨",
        status_unchecked: "로그인 확인 안 됨",
        status_attention: "확인 필요",
        status_unavailable: "사용할 수 없음",
        status_signed_in: "로그인됨",
        status_available: "사용 가능",
        custom_endpoint: "사용자 지정 API 엔드포인트",
        checking_detail: "서버가 설치와 로그인 상태를 확인하는 중이에요.",
        attention_detail: "설치는 됐지만 서버가 모두 확인하지 못했어요.",
        unavailable_detail: "시작 점검을 통과하지 못했어요.",
        not_installed_detail: "서버가 PATH에서 CLI를 찾지 못했어요.",
        old_server: "여기서 설정하려면 서버를 업데이트하세요.",
        sign_in_status: "로그인 상태",
        codex_workspace_unavailable: "ChatGPT 워크스페이스에 접근할 수 없어요. 공유 권한을 확인한 뒤 다시 시도하세요.",
        codex_identity_unverified: "ChatGPT 계정과 워크스페이스를 확인할 수 없어요. 다시 로그인하세요.",
        codex_changed: "ChatGPT 연결이 바뀌었어요. 계정을 다시 선택하세요.",
        active_registration: "사용 중",
        use_registration: "이 계정 사용",
        manage_registration_usage: "사용량 관리",
        registration_usage_help: "사용량을 보려면 브라우저에서 해당 ChatGPT 계정으로 로그인하세요.",
        registration_needs_login: "다시 로그인 필요",
        signed_in_as: |email| format!("{email} 계정으로 로그인했어요."),
        signed_in: "로그인했어요.",
        starting: "로그인을 시작하는 중…",
        verifying: "계정을 확인하는 중…",
        finish_in_browser: "브라우저에서 로그인을 마치세요.",
        enter_code: "로그인 페이지에 이 코드를 입력하세요:",
        finish_in_terminal: "아래 터미널에서 로그인을 마치세요.",
        enter_credentials: "에이전트가 요청하는 인증 정보를 입력하세요.",
        paste_code: "로그인 페이지를 연 뒤 받은 코드를 아래에 붙여 넣으세요.",
        google_code: "Antigravity 페이지에 나온 코드",
        submit_credentials: "계속",
        sign_in_here: "서버가 실행 중인 컴퓨터에서 로그인해요.",
        sign_in_own_agy: "내 agy CLI에 로그인해요. 터미널에서도 같은 로그인을 써요.",
        sign_in_with_cli: |command| format!("터미널에서 `{command}`를 실행한 뒤 새로고침하세요."),
        sign_in_in_app: "로그인하면 브라우저가 열려요.",
        sign_in_unknown: "서버가 로그인 여부를 확인하지 않았어요.",
        external_setup: "여기서는 로그인할 수 없어요. 안내를 따르세요.",
        sign_in: "로그인",
        retry_sign_in: "다시 로그인",
        change_account: "계정 변경",
        open_browser: "브라우저 열기",
        copy_link: "로그인 링크 복사",
        sign_out: "로그아웃",
        sign_out_title: |name| format!("{name}에서 로그아웃할까요?"),
        sign_out_body: "이 로그인을 쓰는 실행 중인 스레드는 멈춰요. 스레드 기록은 남아요.",
        run_login: "터미널에서 로그인",
        terminal_failed: "터미널에서 로그인을 마치지 못했어요.",
        open_guide: "안내 열기",
        terminal_placeholder: mac_or("입력하고 Return을 누르세요", "입력하고 Enter를 누르세요"),
        setup_failed: "설정하지 못했어요. 다시 시도하세요.",
        runtime: "런타임",
        runtime_help: "서버가 설치하고 실행하는 사본이에요.",
        runtime_checking: "런타임을 확인하는 중…",
        downloading: |done, total| match total {
            Some(total) => format!("{total:.1}MB 중 {done:.1}MB 다운받는 중…"),
            None => format!("{done:.1}MB 다운받는 중…"),
        },
        extracting: "압축을 푸는 중…",
        verifying_download: "다운받은 파일을 확인하는 중…",
        installed: "설치했어요.",
        using_local: |version| match version {
            Some(version) => format!("이 컴퓨터에 설치된 Codex를 써요. {version}"),
            None => "이 컴퓨터에 설치된 Codex를 써요.".to_owned(),
        },
        managed_copy: |version| match version {
            Some(version) => format!("서버가 관리하는 사본을 써요. {version}"),
            None => "서버가 관리하는 사본을 써요.".to_owned(),
        },
        custom_unavailable: "아래에 정한 경로를 실행할 수 없어요.",
        custom_unchecked: "켜면 아래에 정한 경로를 확인해요.",
        download_size: |size| format!("설치 안 됨. {size}MB를 다운받아요."),
        not_installed: "설치 안 됨",
        cannot_install: "이 서버에서는 설치할 수 없어요. 아래에 경로를 정하세요.",
        install: "설치",
        update: "업데이트",
        reinstall: "다시 설치",
        retry_install: "다시 시도",
        install_managed: "서버용 사본 설치",
        remove_runtime: "다운받은 런타임 제거",
        remove_runtime_title: "다운받은 런타임을 제거할까요?",
        remove_runtime_body: "로그인과 스레드 기록은 남아요.",
        claude_cli_missing: "Claude Code를 찾지 못했어요. Claude Agent SDK에는 들어 있지 않아요. 아래에서 설치하거나 경로를 정하세요.",
        claude_cli_missing_at: |path| {
            format!(
                "`{path}`에서 Claude Code를 찾지 못했어요. 아래에서 경로를 고치거나, 경로를 지워 PATH에서 찾게 하세요."
            )
        },
        claude_code_install_consent: |server| {
            let place = match server {
                Some(server) => format!("{server} 서버 컴퓨터"),
                None => "이 컴퓨터".to_owned(),
            };
            format!(
                "로그인하려면 먼저 Claude Code를 설치하세요. 설치하면 {place}에서 터미널을 열고 claude.ai의 Anthropic 공식 설치 프로그램을 실행해요."
            )
        },
        copy_install_command: "명령어 복사",
        claude_code_installing: "아래 터미널에서 Claude Code를 설치하는 중이에요. 끝나면 tern이 다시 찾아요.",
        claude_code_looking: "Claude Code를 찾는 중…",
        claude_code_not_found: |shell| match shell {
            Shell::Posix => {
                "설치 프로그램은 끝났지만 Claude Code를 아직 찾지 못했어요. 터미널에서 무엇이 잘못됐는지 확인한 뒤 다시 시도하세요. 직접 설치해도 돼요. Homebrew에서는 `brew install --cask claude-code`를 실행하세요."
            }
            Shell::PowerShell => {
                "설치 프로그램은 끝났지만 Claude Code를 아직 찾지 못했어요. 터미널에서 무엇이 잘못됐는지 확인한 뒤 다시 시도하세요. 직접 설치해도 돼요. WinGet에서는 `winget install Anthropic.ClaudeCode`를 실행하세요."
            }
        },
        check_again: "다시 확인",
        claude_cli_fix_path: "로그인하려면 먼저 Claude Code 경로를 고치세요.",
        claude_sdk: "Claude Agent SDK",
        claude_sdk_help: "tern이 Claude Code를 실행할 때 쓰는 Anthropic의 SDK예요. 필요할 때 서버가 설치해요. Claude Code는 들어 있지 않아요.",
        claude_sdk_checking: "SDK를 확인하는 중…",
        claude_sdk_local: |version| match version {
            Some(version) => format!("Claude 어댑터 폴더에 있는 SDK를 써요. {version}"),
            None => "Claude 어댑터 폴더에 있는 SDK를 써요.".to_owned(),
        },
        claude_sdk_installed: |version| match version {
            Some(version) => format!("설치했어요. {version}"),
            None => "설치했어요.".to_owned(),
        },
        claude_sdk_consent: |version, server| {
            // A version such as v0.3.321 is read ending in a number, which
            // takes 을; the name alone ends in SDK, which takes 를.
            let sdk = match version {
                Some(version) => format!("Anthropic의 Claude Agent SDK {version}을"),
                None => "Anthropic의 Claude Agent SDK를".to_owned(),
            };
            match server {
                Some(server) => {
                    format!(
                        "설치하면 {sdk} npm 레지스트리에서 {server} 서버의 컴퓨터로 다운받아요."
                    )
                }
                None => {
                    let onto = mac_or("이 Mac으로", "이 컴퓨터로");
                    format!("설치하면 {sdk} npm 레지스트리에서 {onto} 다운받아요.")
                }
            }
        },
        claude_sdk_terms: "사용에는 Anthropic의 상용 약관(Commercial Terms)이 적용돼요.",
        claude_sdk_terms_link: "상용 약관 보기",
        claude_sdk_missing: "Claude Agent SDK가 설치되지 않았어요. 아래에서 설치하세요.",
        claude_sdk_unreachable: "npm 레지스트리에서 Claude Agent SDK를 다운받지 못했어요. 네트워크 연결과 프록시 설정을 확인한 뒤 다시 시도하세요.",
        claude_sdk_checksum: "다운받은 파일이 tern이 확인하는 체크섬과 달라서 설치하지 않았어요. 다시 시도하세요. 계속 그러면 네트워크에서 파일이 바뀌고 있는 거예요.",
        claude_sdk_disk_full: "Claude Agent SDK를 설치할 디스크 공간이 부족해요. 공간을 비운 뒤 다시 시도하세요.",
        claude_sdk_remove: "SDK 제거",
        claude_sdk_remove_title: "Claude Agent SDK를 제거할까요?",
        claude_sdk_remove_body: "다시 설치할 때까지 Claude Code를 실행할 수 없어요. 로그인과 스레드 기록은 남아요.",
        claude_sdk_install_title: "Claude Agent SDK를 설치할까요?",
        claude_sdk_install_then_send: "Claude Code를 실행하려면 필요해요. 설치가 끝나면 메시지를 보내요.",
        claude_sdk_send_waits: "Claude Code로 보내려면 Claude Agent SDK를 설치하세요.",
        codex_mode: "실행 방식",
        codex_mode_help: "내 Codex CLI와 그 로그인을 써요. 또는 서버가 설치한 사본에 ChatGPT로 로그인해요.",
        codex_mode_existing: "내 Codex CLI",
        codex_mode_managed: "ChatGPT 로그인",
        google_mode: "실행 방식",
        google_mode_help: "내 agy CLI와 그 Google 로그인을 써요. 또는 서버가 설치한 ACP 런타임을 써요.",
        google_mode_existing: "내 agy CLI",
        google_mode_managed: "서버 관리 런타임",
        models: "모델",
        model_count: |count| format!("모델 {count}개"),
        no_models: "아직 목록에 없어요.",
        show_models: "모델 보기",
        hide_models: "모델 숨기기",
        default_model: "기본",
        binary_path: "실행 파일 경로",
        binary_path_help: |binary| format!("비워 두면 서버가 PATH에서 `{binary}`를 찾아요."),
        runtime_path_help: "비워 두면 서버가 설치한 런타임을 써요.",
        path_found_auto: |version| match version {
            Some(version) => format!("자동으로 찾았어요. {version}"),
            None => "자동으로 찾았어요.".to_owned(),
        },
        path_not_found_auto: "자동으로 찾지 못했어요. 경로를 정하거나 설치하세요.",
        path_runs: |path, version| match version {
            Some(version) => format!("{path}를 실행해요. {version}"),
            None => format!("{path}를 찾았어요."),
        },
        path_not_absolute: by_platform(
            "/opt/homebrew/bin/codex처럼 전체 경로를 쓰세요.",
            r"C:\Tools\codex.exe처럼 전체 경로를 쓰세요.",
            "/usr/local/bin/codex처럼 전체 경로를 쓰세요.",
        ),
        path_missing: |path| format!("{path}에 파일이 없어요."),
        path_folder: |path| format!("{path}는 폴더예요."),
        path_not_executable: |path| format!("{path}는 실행할 수 없어요."),
        path_server_failed: |reason| format!("서버가 실행하지 못했어요: {reason}"),
        path_unchecked: "켜면 확인해요.",
        choose_binary: |name| format!("{name} 실행 파일 선택"),
        google_not_added: "아직 추가하지 않았어요.",
        add_google: "Antigravity 추가",
        add_google_title: "Antigravity를 추가할까요?",
        add_google_body: "내 agy CLI와 Google 로그인으로 연결해요. 추가한 뒤 서버 관리 ACP 런타임으로 바꿀 수도 있어요.",
        add: "추가",
        remove_google: "Antigravity 제거",
        remove_google_title: "Antigravity를 제거할까요?",
        remove_google_body: "설정을 지우고 꺼요. 런타임, 로그인, 스레드 기록은 남아요.",
        picker_title: "ChatGPT 계정 선택",
        picker_body: "OpenAI에서 여기서 고른 계정으로 로그인하세요.",
        picker_other: "다른 계정 사용",
        picker_remove: "계정 제거",
        picker_continue: "ChatGPT로 계속",
        reorder_account: "끌어서 순서를 바꾸거나 위아래 방향키를 누르세요",
        account_order_failed: "계정 순서를 저장하지 못했어요. 다시 시도하세요.",
        account_page_title: |provider| format!("{provider} 계정"),
        back_to_providers: "에이전트 목록으로",
        status_disconnected: "연결 끊김",
        accounts_count: |count| format!("계정 {count}개"),
        other_accounts_codex: "로그인을 따로 쓰는 Codex를 추가해요.",
        other_accounts_google: "Google 계정마다 Antigravity와 로그인을 따로 둬요. 런타임은 함께 써요.",
        add_account: "계정 추가",
        shadow_mode: "별도 Codex 홈",
        shadow_intro: "이 서버에 별도 Codex 홈을 만들어요. 로그인하려면 서버 터미널에 접근할 수 있어야 해요.",
        shadow_local: "이 컴퓨터의 터미널에서 서버 기본 디렉터리의 절대 경로와 아래 ID를 넣어 실행하세요.",
        shadow_remote: "원격 서버의 터미널에서 서버 기본 디렉터리의 절대 경로와 아래 ID를 넣어 실행하세요.",
        shadow_copy: "ID 복사",
        shadow_check: "로그인 확인",
        shadow_failed: "홈 생성 여부를 확인하지 못했어요. 중복 생성을 피하려면 여기서 다시 시도하세요.",
        shadow_unverified: "로그인을 확인하지 못했어요. 서버 터미널에서 계정과 워크스페이스를 확인하세요.",
        shadow_expired: "연결이나 계정이 변경됐어요. 다시 시도하기 전에 계정 목록을 확인하세요.",
        shadow_name: "제어 문자 없이 256바이트 이내로 이름을 입력하세요.",
        add_codex_title: "ChatGPT 계정 추가",
        add_codex_body: "계정마다 Codex 인스턴스와 로그인을 따로 둬요. 로그인 페이지에서 다른 계정을 고르세요.",
        add_google_account_title: "Antigravity 계정 추가",
        add_google_account_body: "서버가 관리하는 Antigravity 인스턴스와 전용 프로필을 추가해요. 추가한 카드에서 다른 Google 계정으로 로그인하세요.",
        account_name: "계정 이름",
        account_name_help: "에이전트 목록과 모델 선택에 표시돼요.",
        account_name_placeholder: "예: 개인, 회사",
        account_name_default: "개인",
        several_accounts_note: |agent| {
            format!(
                "{agent} 계정을 여러 개 관리하는 건 권장하지 않아요. 서비스 약관에 어긋날 수 있어요."
            )
        },
        adding_account: "계정 추가 중…",
        continue_label: "계속",
        finish_later: "나중에 마치기",
        preparing_account: "계정을 준비하는 중…",
        remove_account: "계정 제거",
        remove_account_title: |name| format!("{name} 계정을 제거할까요?"),
        remove_google_account_body: "서버가 로그아웃을 확인한 뒤 이 계정의 전용 프로필을 삭제해요. 로그아웃에 실패하면 계정을 설정에 남겨요. 스레드 기록은 남아요.",
        remove_account_body: "설정을 지우고 꺼요. 스레드 기록은 남아요.",
    },
    accounts: &KO_ACCOUNTS,
    comparison: &UsageComparison {
        title: "계정별 사용량",
        help: "저장한 Claude 계정과 에이전트 인스턴스의 최근 사용량을 비교해요.",
        empty: "사용량을 확인하면 여기에 표시해요.",
        cached: "마지막 기록",
        checked: |at| format!("{at} 확인"),
        check_unknown: "확인 시간 알 수 없음",
        needs_access: "사용량을 보려면 접근 권한이 필요해요",
        unsupported: "이 계정은 사용량 한도를 제공하지 않아요",
        unavailable: "사용량을 확인하지 못했어요",
        missing: "아직 확인한 사용량이 없어요",
    },
    model_picker: &KO_MODEL_PICKER,
    account_switch: &KO_ACCOUNT_SWITCH,
    limits: &KO_LIMITS,
    cancel: "취소",
    remove: "제거",
    choose_ellipsis: "선택…",
    reset_to_automatic: "자동으로 되돌리기",
    setting_check_every: [
        "에이전트 상태 확인 간격",
        "tern을 쓰는 동안 로그인, 모델, 사용량 한도를 다시 확인해요. 길면 한도가 늦게 바뀌고 짧으면 배터리를 더 써요. 최대 60분, 기본값은 5분이에요.",
        "새로고침 주기 간격 사용량 한도 상태 분 배터리 refresh interval usage limit",
    ],
    setting_stop_idle: [
        "에이전트 자동 종료",
        "턴이 끝난 에이전트를 종료해 메모리를 비워요. 줄이면 다음 답이 늦어져요. 대화를 이어받지 못하는 에이전트는 30분 이상 유지해요. 기본 2분, 최대 240분이에요.",
        "쉬는 유휴 대기 프로세스 램 성능 분 idle memory release",
    ],
    setting_stop_failing_claude: [
        "오류 턴 자동 중지",
        "다시 시도만 하거나 응답이 없으면 중지해요. 줄이면 느린 답도 끊길 수 있어요. 기본 10분, 최대 180분이에요.",
        "claude 클로드 응답 없음 실패 재시도 장애 시간 초과 멈춤 분 retry timeout outage api",
    ],
    setting_stop_silent_antigravity: [
        "무응답 턴 자동 중지",
        "진행이 없으면 턴을 중지하고 에이전트를 다시 시작해요. 줄이면 오래 생각하는 턴도 끊길 수 있어요. 기본 15분, 최대 180분이에요.",
        "antigravity 안티그래비티 agy 응답 없음 멈춤 먹통 시간 초과 재시작 분 timeout stuck silent",
    ],
    holds_for_every_account: "모든 Antigravity 계정에 적용돼요.",
    setting_say_no_response: [
        "무응답 표시",
        "Antigravity와 ACP 에이전트가 응답하지 않으면 대화에 표시해요. 턴은 계속돼요. 기본 2분, 최대 60분이에요.",
        "응답 없음 응답이 없는 에이전트 알리기 멈춤 먹통 분 agy silent notice response",
    ],
    minutes: ["분", "분"],
    automatic: "자동",
};

/// The Claude accounts tern keeps, in the settings, the thread panel and a
/// usage limit notice.
pub struct AccountStrings {
    /// The accounts' name in settings search, where Claude's card is not
    /// around it.
    pub section: &'static str,
    /// The accounts' row in Claude Code's card.
    pub row: &'static str,
    pub section_help: &'static str,
    pub keywords: &'static str,
    pub auto_switch: &'static str,
    pub auto_switch_help: &'static str,
    pub return_to_higher: &'static str,
    pub return_to_higher_help: &'static str,
    pub order_keywords: &'static str,
    pub drag_to_reorder: &'static str,
    pub waiting_to_go_back: fn(&str, &str) -> String,
    pub current: &'static str,
    pub current_not_kept: &'static str,
    pub signed_out: &'static str,
    pub loading: &'static str,
    pub empty: &'static str,
    pub add: &'static str,
    pub add_help: &'static str,
    /// [`Self::add_help`] while the server finds the account in use signed
    /// out, which a new folder would not change.
    pub add_help_signed_out: &'static str,
    pub preparing: &'static str,
    pub keeping_added: &'static str,
    pub signing_in: &'static str,
    pub signing_in_again: fn(&str) -> String,
    /// Signing in where Claude runs, which names no account.
    pub signing_in_here: &'static str,
    pub terminal_hint: &'static str,
    pub added: fn(&str) -> String,
    pub finish_help: fn(&str) -> String,
    pub switch_now: &'static str,
    pub stay: &'static str,
    pub done: &'static str,
    pub in_use: &'static str,
    pub default_badge: &'static str,
    pub default_help: &'static str,
    pub needs_sign_in: &'static str,
    pub needs_sign_in_help: &'static str,
    /// Under the account Claude runs with, while the server finds it signed
    /// out. ‘Sign In’ is the card's own, above the accounts.
    pub signed_out_in_use: &'static str,
    pub sign_in: &'static str,
    pub sign_in_to: fn(&str) -> String,
    pub switch: &'static str,
    pub switch_account: &'static str,
    pub switch_to: fn(&str) -> String,
    pub add_account: &'static str,
    pub manage: &'static str,
    pub actions: &'static str,
    pub rename: &'static str,
    pub remove: &'static str,
    pub remove_title: fn(&str) -> String,
    pub remove_body: &'static str,
    pub limits_unknown: &'static str,
    /// An account's limits being checked by the refresh.
    pub checking: &'static str,
    /// Why checking an account's limits failed, which leaves its last
    /// reading showing as old.
    pub check_signed_out: &'static str,
    pub check_offline: &'static str,
    pub check_rate_limited: &'static str,
    pub check_unavailable: &'static str,
    pub check_turn_running: &'static str,
    pub remote: &'static str,
    /// Once, after tern stopped keeping sign-ins of its own.
    pub sign_in_again_notice: &'static str,
    pub switched: fn(&str) -> String,
    pub switched_resuming: fn(&str) -> String,
    pub switched_while_running: fn(&str) -> String,
    pub went_back: fn(&str) -> String,
    pub all_limited: fn(Option<&str>) -> String,
    pub limit_reset: fn(bool) -> String,
    pub error_needs_sign_in: &'static str,
    pub error_already: &'static str,
    pub error_unknown: &'static str,
    /// What tern says of an account added twice, each on a line of its own:
    /// which it is, how to add another, and how to sign in to it again.
    pub error_already_kept: fn(&str) -> String,
    pub error_already_kept_add: &'static str,
    pub error_already_kept_again: &'static str,
    pub error_signed_in_to_another: fn(&str) -> String,
    pub error_signed_in_to_another_help: &'static str,
    pub error_in_use: &'static str,
    pub error_still_running: &'static str,
    pub error_default: &'static str,
    pub error_save_interrupted: &'static str,
    pub error_no_server: &'static str,
    pub error_logout: fn(&str) -> String,
    pub error_failed: fn(&str) -> String,
}

static EN_ACCOUNTS: AccountStrings = AccountStrings {
    section: "Claude accounts",
    row: "Accounts",
    section_help: mac_or(
        "Keep several Claude accounts, each signed in with Claude Code in a folder of its own, and switch Claude on this Mac between them. Sessions carry on in the account you switch to.",
        "Keep several Claude accounts, each signed in with Claude Code in a folder of its own, and switch Claude on this computer between them. Sessions carry on in the account you switch to.",
    ),
    keywords: "claude account accounts switch sign in login limit usage",
    auto_switch: "Switch accounts automatically",
    auto_switch_help: "When Claude hits a usage limit, switch at once to the first account in the list with room and resume the stopped turns.",
    return_to_higher: "Go back to a higher account when its limit resets",
    return_to_higher_help: "When an account above the one in use has room again, switch to the highest of them. tern waits up to 10 minutes for the Claude turns running to end.",
    order_keywords: "claude account order priority first higher in order reset drag",
    drag_to_reorder: "Drag to reorder",
    waiting_to_go_back: |name, when| {
        format!(
            "{name}'s limit reset. tern switches back to it once the Claude turns running now end, or {when} at the latest."
        )
    },
    current: "Signed in now",
    current_not_kept: "Claude runs with an account that is not in the list.",
    signed_out: "Claude Code is not signed in in the folder Claude runs with.",
    loading: "Loading saved accounts…",
    empty: "No accounts yet.",
    add: "Add Account",
    add_help: "Sign in to another account in the browser, in a folder of its own. Claude keeps the account it uses now.",
    add_help_signed_out: "Sign in to another account in the browser, in a folder of its own. To sign in to the current account again, use the Sign In button above.",
    preparing: "Making a folder for the account…",
    keeping_added: "Keeping the new account…",
    signing_in: "In the browser that opens, sign in to the account to add.\nIf it goes straight to an account you already added, sign out of claude.ai there or open the link below in a private window.",
    signing_in_again: |name| format!("In the browser that opens, sign in to {name}."),
    signing_in_here: "In the browser that opens, sign in to the account Claude should use.",
    terminal_hint: "If the browser does not open, open the link below.",
    added: |name| format!("Added {name}."),
    finish_help: |active| format!("Switch Claude to it now, or keep using {active}."),
    switch_now: "Switch Now",
    stay: "Not Now",
    done: "Done",
    in_use: "In use",
    default_badge: "Default",
    default_help: "The account in Claude Code's own folder. tern doesn't remove it. Sign out of it with Claude Code.",
    needs_sign_in: "Needs sign-in",
    needs_sign_in_help: "No folder is signed in to this account. Sign in to it again to switch to it.",
    signed_out_in_use: "This sign-in no longer works. Use ‘Sign In’ above.",
    sign_in: "Sign In",
    sign_in_to: |name| format!("Sign in to {name} again"),
    switch: "Switch",
    switch_account: "Switch Account",
    switch_to: |name| format!("Switch to {name}"),
    add_account: "Add Account…",
    manage: "Manage Accounts…",
    actions: "Actions",
    rename: "Rename",
    remove: "Remove",
    remove_title: |name| format!("Remove {name}?"),
    remove_body: "tern signs the account's folder out with Claude Code and removes the folder. Its sessions stay.",
    limits_unknown: "Limits not seen yet",
    checking: "Checking…",
    check_signed_out: "Couldn’t check: the account is signed out. Sign in to it again with Claude Code.",
    check_offline: "Couldn’t reach Anthropic. These limits are old. Check your connection and refresh again.",
    check_rate_limited: "Anthropic asked to wait. These limits are old. Refresh again in a few minutes.",
    check_unavailable: "Claude Code didn’t return limits for it. These limits are old. Refresh again in a few minutes.",
    check_turn_running: "Couldn’t check while a turn runs on this account. These limits are old. Refresh again when it ends.",
    remote: mac_or(
        "Accounts switch only for a server on this Mac. The accounts' folders are on the computer the server runs on.",
        "Accounts switch only for a server on this computer. The accounts' folders are on the computer the server runs on.",
    ),
    sign_in_again_notice: "tern now keeps each Claude account in a folder of its own and no longer keeps copies of sign-ins, so it deleted the old copies. Sign in once more to the accounts marked 'Needs sign-in' under Claude Code in Settings.",
    switched: |name| format!("Switched Claude to {name}."),
    switched_resuming: |name| {
        format!("Switched Claude to {name}. The stopped turn resumes in a few seconds.")
    },
    switched_while_running: |name| {
        format!(
            "Switched Claude to {name}. Turns running now finish on the account they started with, and the next ones use {name}."
        )
    },
    went_back: |name| format!("Went back to {name}, whose limit reset."),
    all_limited: |when| match when {
        Some(when) => format!("Every Claude account is at its limit. tern carries on {when}."),
        None => "Every Claude account is at its limit. tern carries on once one resets.".to_owned(),
    },
    limit_reset: |resuming| {
        if resuming {
            "Claude's limit reset. The stopped turns carry on.".to_owned()
        } else {
            "Claude's limit reset.".to_owned()
        }
    },
    error_needs_sign_in: "No folder is signed in to this account. Sign in to it again.",
    error_already: "That account is already in use.",
    error_unknown: "tern does not keep that account.",
    error_already_kept: |name| {
        format!("{name} is already in the list, so tern removed the new folder.")
    },
    error_already_kept_add: "To add a different account, sign out of claude.ai in the browser or use a private window.",
    error_already_kept_again: "To sign in to this account again, use ‘Sign In’ above.",
    error_signed_in_to_another: |name| {
        format!("You signed in to {name}, so tern didn't keep that sign-in.")
    },
    error_signed_in_to_another_help: "Change the account in the browser, then sign in again.",
    error_in_use: "Claude is using this account. Switch to another one first.",
    error_still_running: "A Claude turn is still finishing on this account. Remove the account once it ends.",
    error_default: "This account is in Claude Code's own folder. Sign out of it with Claude Code instead.",
    error_save_interrupted: "Could not save Claude accounts. Restart tern to reload the saved list, then try again.",
    error_no_server: mac_or(
        "No server on this Mac is connected to switch. Try again once it connects.",
        "No server on this computer is connected to switch. Try again once it connects.",
    ),
    error_logout: |error| {
        format!("Claude Code couldn't sign the account's folder out, so tern kept it. {error}")
    },
    error_failed: |error| format!("Could not change the account. {error}"),
};

static KO_ACCOUNTS: AccountStrings = AccountStrings {
    section: "Claude 계정",
    row: "계정",
    section_help: mac_or(
        "Claude 계정마다 Claude Code로 로그인한 폴더를 따로 두고 이 Mac의 Claude가 쓸 계정을 바꿔요. 세션은 바꾼 계정에서 이어져요.",
        "Claude 계정마다 Claude Code로 로그인한 폴더를 따로 두고 이 컴퓨터의 Claude가 쓸 계정을 바꿔요. 세션은 바꾼 계정에서 이어져요.",
    ),
    keywords: "계정 전환 로그인 한도 사용량 claude account switch",
    auto_switch: "계정 자동 전환",
    auto_switch_help: "Claude가 사용량 한도에 도달하면 목록에서 한도가 남은 첫 번째 계정으로 바로 바꿔요. 멈춘 실행은 이어서 해요.",
    return_to_higher: "더 높은 순위 계정의 한도가 풀리면 돌아가기",
    return_to_higher_help: "지금 쓰는 계정보다 위에 있는 계정에 한도가 다시 생기면 그중 가장 위 계정으로 돌아가요. 실행 중인 Claude가 끝나기를 최대 10분 기다려요.",
    order_keywords: "계정 순서 우선순위 1순위 상위 전환 순서대로 한도 드래그 claude account order priority",
    drag_to_reorder: "끌어서 순서 바꾸기",
    waiting_to_go_back: |name, when| {
        format!(
            "{name} 계정의 한도가 풀렸어요. 실행 중인 Claude가 끝나면 이 계정으로 돌아가요. 늦어도 {when}에는 바꿔요."
        )
    },
    current: "현재 계정",
    current_not_kept: "Claude가 목록에 없는 계정을 쓰고 있어요.",
    signed_out: "Claude가 쓰는 폴더에 Claude Code 로그인이 되어 있지 않아요.",
    loading: "저장한 계정을 불러오는 중…",
    empty: "저장한 계정이 없어요.",
    add: "계정 추가",
    add_help: "브라우저에서 다른 계정으로 로그인해요. 새 계정은 자기 폴더에 저장돼요. Claude는 지금 계정을 계속 써요.",
    add_help_signed_out: "브라우저에서 다른 계정으로 로그인해요. 새 계정은 자기 폴더에 저장돼요. 지금 계정에 다시 로그인하려면 위의 로그인 버튼을 눌러 주세요.",
    preparing: "계정 폴더를 만드는 중…",
    keeping_added: "새 계정을 저장하는 중…",
    signing_in: "열린 브라우저에서 추가할 계정으로 로그인해 주세요.\n이미 추가한 계정으로 바로 넘어가면 claude.ai에서 로그아웃하거나 아래 링크를 시크릿 창에서 열어 주세요.",
    signing_in_again: |name| format!("열린 브라우저에서 {name} 계정으로 로그인해 주세요."),
    signing_in_here: "열린 브라우저에서 Claude가 쓸 계정으로 로그인해 주세요.",
    terminal_hint: "브라우저가 열리지 않으면 아래 링크를 여세요.",
    added: |name| format!("{name} 계정을 추가했어요."),
    finish_help: |active| format!("지금 이 계정으로 바꾸거나 {active} 계정을 계속 쓸 수 있어요."),
    switch_now: "지금 전환",
    stay: "나중에",
    done: "완료",
    in_use: "사용 중",
    default_badge: "기본",
    default_help: "Claude Code 기본 폴더에 로그인된 계정이에요. tern에서는 제거할 수 없어요. 로그아웃은 Claude Code에서 하세요.",
    needs_sign_in: "로그인 필요",
    needs_sign_in_help: "이 계정으로 로그인된 폴더가 없어요. 다시 로그인하면 전환할 수 있어요.",
    signed_out_in_use: "로그인이 풀렸어요. 위의 ‘로그인’을 눌러 주세요.",
    sign_in: "로그인",
    sign_in_to: |name| format!("{name} 계정으로 다시 로그인"),
    switch: "전환",
    switch_account: "계정 전환",
    switch_to: |name| format!("{name} 계정으로 전환"),
    add_account: "계정 추가…",
    manage: "계정 관리…",
    actions: "작업",
    rename: "이름 바꾸기",
    remove: "제거",
    remove_title: |name| format!("{name} 계정을 제거할까요?"),
    remove_body: "Claude Code로 이 계정 폴더에서 로그아웃한 뒤 폴더를 지워요. 세션은 그대로 남아요.",
    limits_unknown: "아직 한도를 확인하지 못했어요",
    checking: "확인 중…",
    check_signed_out: "로그아웃된 계정이라 확인하지 못했어요. Claude Code로 이 계정에 다시 로그인하세요.",
    check_offline: "Anthropic에 연결하지 못했어요. 지난 기록이에요. 인터넷 연결을 확인하고 다시 새로고침하세요.",
    check_rate_limited: "요청이 많아 잠시 기다려야 해요. 지난 기록이에요. 몇 분 뒤에 다시 새로고침하세요.",
    check_unavailable: "Claude Code가 한도를 알려 주지 않았어요. 지난 기록이에요. 몇 분 뒤에 다시 새로고침하세요.",
    check_turn_running: "이 계정으로 작업하는 중이라 확인하지 못했어요. 지난 기록이에요. 작업이 끝나면 다시 새로고침하세요.",
    remote: mac_or(
        "계정 전환은 이 Mac에서 실행 중인 서버에서만 할 수 있어요. 계정 폴더는 서버가 실행되는 컴퓨터에 있어요.",
        "계정 전환은 이 컴퓨터에서 실행 중인 서버에서만 할 수 있어요. 계정 폴더는 서버가 실행되는 컴퓨터에 있어요.",
    ),
    sign_in_again_notice: "이제 Claude 계정마다 폴더를 따로 쓰고 로그인 정보를 tern에 저장하지 않아요. 그래서 저장해 둔 로그인 정보를 지웠어요. 설정의 Claude Code에서 '로그인 필요'로 표시된 계정에 한 번만 다시 로그인하세요.",
    switched: |name| format!("{name} 계정으로 바꿨어요."),
    switched_resuming: |name| {
        format!("{name} 계정으로 바꿨어요. 멈춘 실행은 몇 초 뒤에 이어서 해요.")
    },
    switched_while_running: |name| {
        format!(
            "{name} 계정으로 바꿨어요. 실행 중인 Claude는 원래 계정으로 끝나요. 다음 실행부터 이 계정을 써요."
        )
    },
    went_back: |name| format!("{name} 계정의 한도가 풀려서 다시 이 계정으로 바꿨어요."),
    all_limited: |when| match when {
        Some(when) => format!("모든 Claude 계정이 한도에 도달했어요. {when}에 이어서 해요."),
        None => "모든 Claude 계정이 한도에 도달했어요. 한도가 풀리면 이어서 해요.".to_owned(),
    },
    limit_reset: |resuming| {
        if resuming {
            "Claude 한도가 풀려서 멈춘 실행을 이어서 해요.".to_owned()
        } else {
            "Claude 한도가 풀렸어요.".to_owned()
        }
    },
    error_needs_sign_in: "이 계정으로 로그인된 폴더가 없어요. 다시 로그인하세요.",
    error_already: "이미 사용 중인 계정이에요.",
    error_unknown: "저장되지 않은 계정이에요.",
    error_already_kept: |name| format!("{name} 계정은 이미 목록에 있어서 새 폴더를 지웠어요."),
    error_already_kept_add: "다른 계정을 추가하려면 브라우저의 claude.ai에서 로그아웃하거나 시크릿 창을 사용해 주세요.",
    error_already_kept_again: "이 계정에 다시 로그인하려면 위의 ‘로그인’을 눌러 주세요.",
    error_signed_in_to_another: |name| format!("{name} 계정으로 로그인해서 저장하지 않았어요."),
    error_signed_in_to_another_help: "브라우저에서 계정을 바꾼 뒤 다시 로그인해 주세요.",
    error_in_use: "지금 쓰고 있는 계정이에요. 먼저 다른 계정으로 전환하세요.",
    error_still_running: "이 계정으로 시작한 Claude 실행이 아직 끝나지 않았어요. 끝난 뒤 다시 제거하세요.",
    error_default: "Claude Code 기본 폴더의 계정이에요. Claude Code에서 로그아웃하세요.",
    error_save_interrupted: "Claude 계정을 저장하지 못했어요. tern을 다시 열어 저장된 목록을 불러온 뒤 다시 시도하세요.",
    error_no_server: mac_or(
        "전환할 이 Mac의 서버가 연결되어 있지 않아요. 연결된 뒤 다시 시도하세요.",
        "전환할 이 컴퓨터의 서버가 연결되어 있지 않아요. 연결된 뒤 다시 시도하세요.",
    ),
    error_logout: |error| {
        format!("Claude Code가 계정 폴더에서 로그아웃하지 못해서 계정을 남겨 두었어요. {error}")
    },
    error_failed: |error| format!("계정을 바꾸지 못했어요. {error}"),
};

/// The question before a thread moves to another account.
pub struct AccountSwitchStrings {
    pub google_title: &'static str,
    pub codex_title: &'static str,
    /// Says what moving to the named account does.
    pub body: fn(&str) -> String,
    pub switch: &'static str,
    /// Shown when the switch cannot be verified.
    pub retry: &'static str,
}

static EN_ACCOUNT_SWITCH: AccountSwitchStrings = AccountSwitchStrings {
    codex_title: "Switch Codex accounts?",
    google_title: "Switch Google accounts?",
    body: |name| {
        format!(
            "Your next message will start a new session with {name}.\nYour earlier messages stay in this thread. The new session starts without them."
        )
    },
    switch: "Switch account",
    retry: "Couldn’t verify the conversation or account. Choose the model again.",
};

static KO_ACCOUNT_SWITCH: AccountSwitchStrings = AccountSwitchStrings {
    codex_title: "Codex 계정을 전환할까요?",
    google_title: "Google 계정을 전환할까요?",
    body: |name| {
        format!(
            "다음 메시지부터 ‘{name}’ 계정으로 새 세션을 시작해요.\n이전 대화는 이 스레드에 남아요. 새 세션에는 전달되지 않아요."
        )
    },
    switch: "계정 전환",
    retry: "대화나 계정을 확인할 수 없어요. 모델을 다시 선택하세요.",
};

/// The composer's model picker.
pub struct ModelPickerStrings {
    pub choose_a_model: &'static str,
    pub google_sign_in: &'static str,
    pub search_models: &'static str,
    pub favorites: &'static str,
    pub add_to_favorites: &'static str,
    pub remove_from_favorites: &'static str,
    pub no_favorites_yet: &'static str,
    pub no_models_found: &'static str,
    pub show_more: &'static str,
    pub show_less: &'static str,
    /// Marks the choice a model uses unless told otherwise.
    pub default_choice: &'static str,
    /// Heads the option column of a model without a reasoning control.
    pub options_heading: &'static str,
    pub effort_heading: &'static str,
    pub no_effort_levels: &'static str,
    pub option_on: &'static str,
    pub option_off: &'static str,
    pub speed_standard: &'static str,
    pub speed_fast: &'static str,
}

static EN_MODEL_PICKER: ModelPickerStrings = ModelPickerStrings {
    choose_a_model: "Choose a model",
    google_sign_in: "Sign in to Google in Settings",
    search_models: "Search models...",
    favorites: "Favorites",
    add_to_favorites: "Add to favorites",
    remove_from_favorites: "Remove from favorites",
    no_favorites_yet: "No favorites yet",
    no_models_found: "No models found",
    show_more: "Show more",
    show_less: "Show less",
    default_choice: "Default",
    options_heading: "Options",
    effort_heading: "Effort",
    no_effort_levels: "No effort levels",
    option_on: "On",
    option_off: "Off",
    speed_standard: "Standard",
    speed_fast: "Fast",
};

static KO_MODEL_PICKER: ModelPickerStrings = ModelPickerStrings {
    choose_a_model: "모델 선택",
    google_sign_in: "설정에서 Google에 로그인하세요",
    search_models: "모델 검색...",
    favorites: "즐겨찾기",
    add_to_favorites: "즐겨찾기에 추가",
    remove_from_favorites: "즐겨찾기에서 제거",
    no_favorites_yet: "아직 즐겨찾기가 없어요",
    no_models_found: "일치하는 모델이 없어요",
    show_more: "더 보기",
    show_less: "간략히 보기",
    default_choice: "기본값",
    options_heading: "옵션",
    effort_heading: "추론 강도",
    no_effort_levels: "추론 강도 없음",
    option_on: "켜짐",
    option_off: "꺼짐",
    speed_standard: "표준",
    speed_fast: "빠름",
};

/// The usage limits in the thread panel, their menu and the dialogs that
/// redeem a reset and allow usage access.
pub struct LimitsStrings {
    pub all_hidden: &'static str,
    pub order_save_failed: &'static str,
    pub section: &'static str,
    pub section_help: &'static str,
    pub auto_resume: &'static str,
    pub auto_resume_help: &'static str,
    pub auto_resume_keywords: &'static str,
    pub snooze: &'static str,
    pub snooze_help: &'static str,
    pub snooze_keywords: &'static str,
    /// Under a server setting until the server sends its settings.
    pub setting_unknown: &'static str,
    /// The menu item that opens a provider's usage page.
    pub usage_page_of: fn(&str) -> String,
    /// A provider's entry in the menu that chooses which show in the thread panel.
    pub menu_item: fn(&str) -> String,
    pub needs_access: &'static str,
    pub unavailable: &'static str,
    pub not_checked: &'static str,
    pub refresh: &'static str,
    pub allow_access: &'static str,
    pub access_changed: &'static str,
    pub access_old_server: &'static str,
    pub access_unconfirmed: &'static str,
    pub allow_access_title: &'static str,
    pub allow_access_body: fn(&str) -> String,
    pub allow: &'static str,
    /// The menu item that redeems a banked reset: the provider, the kind of
    /// reset when it has several, how many are left and when they expire.
    pub use_reset_of: fn(&str, Option<&str>, u64, Option<&str>) -> String,
    pub use_reset: &'static str,
    pub use_reset_title: &'static str,
    pub use_reset_body: &'static str,
    pub use_reset_option_body: fn(&str, &str) -> String,
    pub reset_done: &'static str,
    pub reset_nothing: &'static str,
    pub reset_no_credit: &'static str,
    pub reset_already_used: &'static str,
    pub reset_answered: &'static str,
    /// A window's hover text: where even use would be by now, a whole
    /// percent, and how far the share used runs from it.
    pub pace: fn(u32, Standing) -> String,
    /// Added to a window's hover text when its color comes from its use
    /// projected at the reset rather than its share used.
    pub runs_out_early: &'static str,
}

static EN_LIMITS: LimitsStrings = LimitsStrings {
    all_hidden: "Every agent is hidden. Right-click here to show them.",
    order_save_failed: "Could not save the usage limits order.",
    section: "Usage limits",
    section_help: "Choose what threads do when they reach a limit",
    auto_resume: "Resume after usage limits",
    auto_resume_help: "Automatically resume threads when their usage limits reset. You can cancel auto-resume in each thread.",
    auto_resume_keywords: "usage quota rate limit reset recover continue",
    snooze: "Snooze until limits reset",
    snooze_help: "Snooze threads until their usage limits reset. Enable auto-resume to continue the agent after the reset.",
    snooze_keywords: "usage quota rate limit reset wake recover continue",
    setting_unknown: "Shown once the server sends its settings.",
    usage_page_of: |name| format!("Open {name} Usage Page"),
    menu_item: |name| format!("{name} Usage"),
    needs_access: "Allow usage access to show this provider's limits.",
    unavailable: "Could not read limits.",
    not_checked: "Not checked",
    refresh: "Refresh Usage Limits",
    allow_access: "Allow Usage Access",
    access_changed: "Provider settings changed. If you still need usage access, review the settings again.",
    access_old_server: "Update the server before allowing usage access.",
    access_unconfirmed: "Couldn’t confirm usage access was saved. Check the provider settings.",
    allow_access_title: "Allow usage access?",
    allow_access_body: |name| {
        format!(
            "The server will read {name}'s sign-in and local usage files to show its limits. This is saved on the server."
        )
    },
    allow: "Allow",
    use_reset_of: |name, kind, count, expires| {
        let what = kind.map_or_else(|| name.to_owned(), |kind| format!("{name} {kind}"));
        match expires {
            Some(expires) => format!("Reset {what} Now ({count} left, expires in {expires})…"),
            None => format!("Reset {what} Now ({count} left)…"),
        }
    },
    use_reset: "Reset Now",
    use_reset_title: "Use a reset credit?",
    use_reset_body: "This redeems one credit on your account and clears the current limit windows. It cannot be undone.",
    use_reset_option_body: |label, description| {
        format!("{label}: {description} This cannot be undone.")
    },
    reset_done: "Limits reset.",
    reset_nothing: "There was nothing to reset.",
    reset_no_credit: "No reset credit was left.",
    reset_already_used: "That credit was already used.",
    reset_answered: "The server answered the reset.",
    pace: |pace, standing| {
        let standing = match standing {
            Standing::Ahead(points) => format!("{points}% ahead."),
            Standing::On => "On pace.".to_owned(),
            Standing::Behind(points) => format!("{points}% behind."),
        };
        format!("Even pace: {pace}% by now. {standing}")
    },
    runs_out_early: "At this rate it runs out before it resets.",
};

static KO_LIMITS: LimitsStrings = LimitsStrings {
    all_hidden: "모든 에이전트를 숨겼어요. 여기를 우클릭해서 다시 보이게 하세요.",
    order_save_failed: "사용량 한도를 표시할 순서를 저장하지 못했어요.",
    section: "사용량 한도",
    section_help: "한도에 도달한 스레드의 동작을 설정해요",
    auto_resume: "사용량 한도 후 재개",
    auto_resume_help: "사용량 한도가 초기화되면 스레드를 자동으로 다시 실행해요. 스레드마다 자동 재개를 취소할 수 있어요.",
    auto_resume_keywords: "usage quota rate limit 사용량 한도 초기화 재개 계속",
    snooze: "한도가 초기화될 때까지 미루기",
    snooze_help: "사용량 한도가 초기화될 때까지 스레드를 미뤄요. 초기화 뒤 에이전트가 이어서 하게 하려면 자동 재개를 켜세요.",
    snooze_keywords: "usage quota rate limit 사용량 한도 초기화 미루기 재개",
    setting_unknown: "서버에서 설정을 받으면 표시돼요.",
    usage_page_of: |name| format!("{name} 사용량 페이지 열기"),
    menu_item: |name| format!("{name} 사용량"),
    needs_access: "한도를 보려면 사용량 접근을 허용하세요.",
    unavailable: "한도를 읽지 못했어요.",
    not_checked: "확인 안 됨",
    refresh: "사용량 한도 새로고침",
    allow_access: "사용량 접근 허용",
    access_changed: "에이전트 설정이 바뀌었어요. 사용량 접근이 여전히 필요하면 설정을 다시 확인하세요.",
    access_old_server: "사용량 접근을 허용하려면 서버를 업데이트하세요.",
    access_unconfirmed: "사용량 접근 허용이 저장됐는지 확인하지 못했어요. 에이전트 설정을 확인하세요.",
    allow_access_title: "사용량 접근을 허용할까요?",
    allow_access_body: |name| {
        format!(
            "한도를 확인하려고 서버가 {name}의 로그인 정보와 로컬 사용량 파일을 읽어요. 이 설정은 서버에 저장돼요."
        )
    },
    allow: "허용",
    use_reset_of: |name, kind, count, expires| {
        let what = kind.map_or_else(|| name.to_owned(), |kind| format!("{name} {kind}"));
        match expires {
            Some(expires) => format!("{what} 지금 재설정 ({count}개 남음, {expires} 후 만료)…"),
            None => format!("{what} 지금 재설정 ({count}개 남음)…"),
        }
    },
    use_reset: "지금 재설정",
    use_reset_title: "재설정 크레딧을 사용할까요?",
    use_reset_body: "계정의 크레딧 하나를 써서 지금 한도를 재설정해요. 되돌릴 수 없어요.",
    use_reset_option_body: |label, description| format!("{label}: {description} 되돌릴 수 없어요."),
    reset_done: "한도를 재설정했어요.",
    reset_nothing: "재설정할 사용량이 없었어요.",
    reset_no_credit: "남은 재설정 크레딧이 없어요.",
    reset_already_used: "이미 사용한 크레딧이에요.",
    reset_answered: "서버가 재설정 요청을 처리했어요.",
    pace: |pace, standing| {
        let standing = match standing {
            Standing::Ahead(points) => format!("{points}% 더 썼어요."),
            Standing::On => "적정 속도로 쓰고 있어요.".to_owned(),
            Standing::Behind(points) => format!("{points}% 덜 썼어요."),
        };
        format!("지금 적정 사용량은 {pace}%예요. {standing}")
    },
    runs_out_early: "이 속도면 재설정 전에 바닥나요.",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_text_names_only_the_system_tern_runs_on() {
        for (locale, computer, enter) in [
            (
                Locale::English,
                mac_or("this Mac", "this computer"),
                mac_or("press Return", "press Enter"),
            ),
            (
                Locale::Korean,
                mac_or("이 Mac", "이 컴퓨터"),
                mac_or("Return을", "Enter를"),
            ),
        ] {
            let t = text(locale);
            for line in [
                t.accounts.section_help.to_owned(),
                t.accounts.remote.to_owned(),
                t.accounts.error_no_server.to_owned(),
                (t.providers.claude_sdk_consent)(None, None),
            ] {
                assert!(line.contains(computer), "{line}");
            }
            assert!(t.providers.terminal_placeholder.contains(enter));
            assert!(t.providers.path_not_absolute.contains(by_platform(
                "/opt/homebrew/bin/codex",
                r"C:\Tools\codex.exe",
                "/usr/local/bin/codex"
            )));
        }
    }

    #[test]
    fn installing_claude_by_hand_follows_the_servers_system() {
        for locale in [Locale::English, Locale::Korean] {
            let not_found = text(locale).providers.claude_code_not_found;
            assert!(not_found(Shell::Posix).contains("`brew install --cask claude-code`"));
            assert!(not_found(Shell::PowerShell).contains("`winget install Anthropic.ClaudeCode`"));
        }
    }
}
