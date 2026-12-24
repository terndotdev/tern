//! The notifications' text, in English and Korean: a notification's title,
//! muting a thread, turning notifications on or off, and their settings with
//! whether macOS allows them.
//! `docs/l10n.md` governs how it reads.

use gpui_kit::App;
use tern_l10n::Locale;

/// The notifications' text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// The notifications' text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    // The menu bar, the key map and the palette: turning notifications on or off.
    pub notify_menu: &'static str,

    // A notification's title.
    pub thread_completed: &'static str,
    pub approval_needed: &'static str,
    pub input_needed: &'static str,
    pub usage_limit_reached: &'static str,
    pub thread_failed: &'static str,
    pub workflow_question: &'static str,
    pub workflow_paused: &'static str,
    pub open_thread: &'static str,
    pub open_workflow: &'static str,
    pub dismiss_toast: &'static str,

    // The settings page's Notifications section.
    pub section_notifications: &'static str,
    pub section_notifications_help: &'static str,
    pub setting_notifications: &'static str,
    pub setting_notifications_help: &'static str,
    pub setting_notifications_keywords: &'static str,
    pub setting_in_app: &'static str,
    pub setting_in_app_help: &'static str,
    pub setting_in_app_keywords: &'static str,
    /// The notification modes.
    pub mode_off: &'static str,
    pub mode_notifications: &'static str,
    pub mode_sound: &'static str,
    pub mode_notifications_and_sound: &'static str,
    pub sound_unavailable: fn(&str) -> String,
    pub desktop_delivery_unavailable: &'static str,
    /// In place of the setting's help while macOS does not allow tern's
    /// notifications.
    pub notifications_denied: &'static str,
    /// The button beside it, to tern's page in System Settings.
    pub open_system_settings: &'static str,
}

static EN: Text = Text {
    notify_menu: "Notify When Threads Finish or Need You",

    thread_completed: "Thread completed",
    approval_needed: "Approval needed",
    input_needed: "Input needed",
    usage_limit_reached: "Usage limit reached",
    thread_failed: "Thread failed",
    workflow_question: "Workflow needs a decision",
    workflow_paused: "Workflow paused",
    open_thread: "Open thread",
    open_workflow: "Open workflow",
    dismiss_toast: "Dismiss notification",

    section_notifications: "Notifications",
    section_notifications_help: "Alerts when a thread finishes or needs you",
    setting_notifications: "Thread notifications",
    setting_notifications_help: "System alerts when a thread finishes, fails, or needs input or approval. Applies to this computer while tern is open.",
    setting_notifications_keywords: "notification sound alert completion input approval desktop banner",
    setting_in_app: "In-app notifications",
    setting_in_app_help: "Show an alert in tern when another thread finishes, fails, reaches a usage limit, or needs input or approval.",
    setting_in_app_keywords: "toast pop-up foreground completion input approval",
    mode_off: "Off",
    mode_notifications: "Notifications only",
    mode_sound: "Sound only",
    mode_notifications_and_sound: "Notifications with sound",
    sound_unavailable: |mode| format!("{mode} (sound unavailable)"),
    desktop_delivery_unavailable: if cfg!(windows) {
        "tern couldn’t send a desktop notification. Check Windows Settings > System > Notifications. tern will try again on the next alert."
    } else {
        "tern couldn’t send a desktop notification. Make sure your desktop notification service is running. tern will try again on the next alert."
    },
    notifications_denied: "Notifications for tern are off. Turn them on in System Settings to receive them. Sound only is still available.",
    open_system_settings: "Open System Settings",
};

static KO: Text = Text {
    notify_menu: "스레드가 끝나거나 응답이 필요하면 알림",

    thread_completed: "스레드 완료",
    approval_needed: "승인 필요",
    input_needed: "입력 필요",
    usage_limit_reached: "한도 도달",
    thread_failed: "스레드 실패",
    workflow_question: "워크플로우 결정 필요",
    workflow_paused: "워크플로우 일시 중지",
    open_thread: "스레드 열기",
    open_workflow: "워크플로우 열기",
    dismiss_toast: "알림 닫기",

    section_notifications: "알림",
    section_notifications_help: "스레드가 끝나거나 확인이 필요할 때",
    setting_notifications: "스레드 알림",
    setting_notifications_help: "스레드가 끝나거나 실패하거나 입력이나 승인이 필요하면 시스템 알림을 보내요. tern이 열려 있는 동안 이 컴퓨터에 적용돼요.",
    setting_notifications_keywords: "배너 notification sound 소리 알림음 완료 입력 승인",
    setting_in_app: "앱 내 알림",
    setting_in_app_help: "다른 스레드가 끝나거나 실패하거나 한도에 도달하면 tern 창에 알림을 표시해요. 입력이나 승인이 필요할 때도 표시해요.",
    setting_in_app_keywords: "토스트 팝업 알림 완료 한도 입력 승인 toast",
    mode_off: "끔",
    mode_notifications: "알림만",
    mode_sound: "소리만",
    mode_notifications_and_sound: "알림과 소리",
    sound_unavailable: |mode| format!("{mode} (소리 지원 안 함)"),
    desktop_delivery_unavailable: if cfg!(windows) {
        "데스크톱 알림을 보내지 못했어요. Windows 설정의 시스템 > 알림을 확인하세요. 다음 알림이 오면 다시 시도해요."
    } else {
        "데스크톱 알림을 보내지 못했어요. 데스크톱 알림 서비스가 실행 중인지 확인하세요. 다음 알림이 오면 다시 시도해요."
    },
    notifications_denied: "tern의 알림이 꺼져 있어요. 알림을 받으려면 시스템 설정에서 켜세요. 소리만은 계속 쓸 수 있어요.",
    open_system_settings: "시스템 설정 열기",
};
