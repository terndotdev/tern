//! The updater's text, in English and Korean. `docs/l10n.md` governs how it
//! reads.

use gpui_kit::App;
use tern_l10n::{Locale, mac_or};

/// The updater's text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// The updater's text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    // The settings' About section and its version row.
    pub section: &'static str,
    pub section_help: &'static str,
    pub version: &'static str,
    pub version_keywords: &'static str,
    pub copy_version: &'static str,

    // Where the update stands, under the version.
    pub idle: &'static str,
    pub checking: &'static str,
    pub up_to_date: &'static str,
    pub available: fn(&str) -> String,
    pub downloading: fn(&str, u32) -> String,
    pub ready: fn(&str) -> String,
    pub installing: fn(&str) -> String,
    pub installed: fn(&str) -> String,
    pub check_failed: &'static str,
    pub download_failed: fn(&str) -> String,
    pub install_failed: fn(&str) -> String,

    // Why this tern does not update itself.
    pub unavailable_platform: &'static str,
    pub unavailable_not_bundled: &'static str,
    pub unavailable_not_released: &'static str,
    pub unavailable_unchecked: &'static str,
    pub unavailable_read_only: fn(&str) -> String,

    // What went wrong, after the failure's headline.
    pub reason_unreachable: &'static str,
    pub reason_missing: &'static str,
    pub reason_status: fn(u16) -> String,
    pub reason_too_large: &'static str,
    pub reason_disk: fn(&str) -> String,
    pub reason_untrusted: &'static str,
    pub reason_manifest: &'static str,
    pub reason_changed_release: &'static str,
    pub reason_digest: &'static str,
    pub reason_changed_download: &'static str,
    pub reason_unpack: &'static str,
    pub reason_contents: &'static str,
    pub reason_version: fn(&str) -> String,
    pub reason_signature: &'static str,
    pub reason_unchecked: &'static str,
    pub reason_replace: fn(&str) -> String,
    pub reason_relaunch: &'static str,
    pub updated: fn(&str) -> String,
    pub no_authorization: &'static str,
    pub denied: &'static str,
    pub cancelled: &'static str,
    pub busy: &'static str,
    pub package_failed: &'static str,
    pub installer: &'static str,
    pub unconfirmed: &'static str,
    pub incomplete: &'static str,
    pub timed_out: &'static str,
    pub unsaved: &'static str,
    pub reason_unavailable: &'static str,

    // The buttons.
    pub check: &'static str,
    pub checking_button: &'static str,
    pub download: &'static str,
    pub downloading_button: &'static str,
    pub restart: &'static str,
    pub installing_button: &'static str,
    pub retry: &'static str,

    // The sidebar button's tooltip.
    pub tip_available: fn(&str) -> String,
    pub tip_downloading: fn(&str, u32) -> String,
    pub tip_ready: fn(&str) -> String,
    pub tip_failed: &'static str,

    // The callout over the sidebar's button: what happened, over the version.
    pub callout_available: &'static str,
    pub callout_downloaded: &'static str,
    pub callout_dismiss: &'static str,

    // The dialog before tern restarts.
    pub confirm_title: fn(&str) -> String,
    pub confirm_body: fn(&str) -> String,
    pub authorize_package: &'static str,
    pub confirm_ok: &'static str,
    pub later: &'static str,
}

pub static EN: Text = Text {
    section: "About",
    section_help: "tern's version and updates",
    version: "Version",
    version_keywords: "version update upgrade release new check for updates download restart",
    copy_version: "Copy version",

    idle: "Check for a new version of tern.",
    checking: "Checking for updates…",
    up_to_date: "tern is up to date.",
    available: |version| format!("tern {version} is available."),
    downloading: |version, percent| format!("Downloading tern {version} ({percent}%)"),
    ready: |version| format!("tern {version} is downloaded. Restart tern to install it."),
    installing: |version| format!("Installing tern {version}…"),
    installed: |version| format!("tern {version} is installed. It opens when tern quits."),
    check_failed: "Could not check for updates.",
    download_failed: |version| format!("Could not download tern {version}."),
    install_failed: |version| {
        format!("Could not install tern {version}. The installed version is unchanged.")
    },

    updated: |version| format!("Updated to tern {version}."),
    no_authorization: "System authorization requires pkexec. Update tern with your package manager.",
    denied: "Could not get permission. Check your system’s authentication agent or use your package manager.",
    cancelled: "Update cancelled. Check for updates when you’re ready to try again.",
    busy: "Close other copies of tern and its server, then try again.",
    package_failed: "Update failed. Check tern-desktop in your package manager and repair the installation before trying again.",
    installer: "The installer failed. Check your installation and try again from the original source.",
    unconfirmed: "Could not confirm the update. Check the installed version before trying again.",
    incomplete: "Setup could not finish creating shortcuts. Run Setup again to repair them.",
    timed_out: "The installer took too long. Check whether it’s still running before trying again.",
    unsaved: "Save your changes before restarting.",
    unavailable_platform: "Update tern through the same source you installed it from.",
    unavailable_not_bundled: mac_or(
        "Only tern.app updates itself. This copy runs outside the app.",
        "Update tern through the same source you installed it from.",
    ),
    unavailable_not_released: "This build is not a release, so it does not update itself.",
    unavailable_unchecked: "tern could not check its own signature. Quit tern and open it again.",
    unavailable_read_only: |folder| {
        format!("tern cannot write to {folder}. Move tern.app to Applications to update it.")
    },

    reason_unreachable: "GitHub is not reachable. Check your internet connection.",
    reason_missing: "The latest release has no update files yet. Try again later.",
    reason_status: |status| format!("GitHub answered with error {status}. Try again later."),
    reason_too_large: "GitHub sent a larger file than the release lists.",
    reason_disk: |message| format!("The download could not be saved: {message}."),
    reason_untrusted: "The release did not pass tern's signature check, so nothing was installed.",
    reason_manifest: "The release's update information is not valid.",
    reason_changed_release: "A new release came out while tern was checking. Try again.",
    reason_digest: "The download does not match the release's signed checksum.",
    reason_changed_download: "The downloaded file changed. Download it again.",
    reason_unpack: "The download could not be unpacked.",
    reason_contents: "The download does not hold tern.app alone.",
    reason_version: |found| format!("The download is tern {found}, not the version it names."),
    reason_signature: "The downloaded app is not signed by tern's developer.",
    reason_unchecked: "macOS did not finish checking the downloaded app. Try again.",
    reason_replace: |message| format!("tern.app could not be replaced: {message}."),
    reason_relaunch: "The update is installed, but tern could not restart. Quit tern and open it again.",
    reason_unavailable: "Updating is not available here.",

    check: "Check for Updates",
    checking_button: "Checking…",
    download: "Download",
    downloading_button: "Downloading",
    restart: "Restart to Update",
    installing_button: "Installing…",
    retry: "Try Again",

    tip_available: |version| format!("Download tern {version}"),
    tip_downloading: |version, percent| format!("Downloading tern {version} ({percent}%)"),
    tip_ready: |version| format!("tern {version} is downloaded. Click to restart and install it."),
    tip_failed: "The update failed. Click to try again.",

    callout_available: "A new version is available",
    callout_downloaded: "The update is downloaded",
    callout_dismiss: "Dismiss",

    confirm_title: |version| format!("Restart to install tern {version}?"),
    confirm_body: |running| {
        format!(
            "You’re using tern {running}. Restarting stops running agents. Wait for them to finish first."
        )
    },
    authorize_package: "After tern closes, your system will ask for permission to update the package.",
    confirm_ok: "Restart",
    later: "Later",
};

pub static KO: Text = Text {
    section: "정보",
    section_help: "tern 버전과 업데이트",
    version: "버전",
    version_keywords: "버전 업데이트 새 버전 릴리스 업데이트 확인 다운받기 다시 시작 version update",
    copy_version: "버전 복사",

    idle: "새 버전이 있는지 확인해요.",
    checking: "업데이트를 확인하고 있어요…",
    up_to_date: "최신 버전이에요.",
    available: |version| format!("tern {version} 업데이트가 있어요."),
    downloading: |version, percent| format!("tern {version} 다운받는 중이에요 ({percent}%)"),
    ready: |version| format!("tern {version} 업데이트를 다운받았어요. 다시 시작하면 설치돼요."),
    installing: |version| format!("tern {version} 설치 중이에요…"),
    installed: |version| {
        format!("tern {version} 업데이트를 설치했어요. tern을 종료하면 새 버전이 열려요.")
    },
    check_failed: "업데이트를 확인하지 못했어요.",
    download_failed: |version| format!("tern {version} 업데이트를 다운받지 못했어요."),
    install_failed: |version| {
        format!("tern {version} 업데이트를 설치하지 못했어요. 설치된 버전은 그대로예요.")
    },

    updated: |version| format!("tern {version} 버전으로 업데이트했어요."),
    no_authorization: "시스템 인증에 필요한 pkexec가 없어요. 패키지 관리자로 업데이트하세요.",
    denied: "설치 권한을 받지 못했어요. 시스템 인증 설정을 확인하거나 패키지 관리자로 업데이트하세요.",
    cancelled: "업데이트를 취소했어요. 다시 시도하려면 업데이트를 확인하세요.",
    busy: "다른 tern 창과 서버를 종료한 뒤 다시 시도하세요.",
    package_failed: "업데이트하지 못했어요. 패키지 관리자에서 tern-desktop의 설치 상태를 확인하고 복구한 뒤 다시 시도하세요.",
    installer: "설치하지 못했어요. 설치 상태를 확인한 뒤 처음 설치한 곳에서 다시 시도하세요.",
    unconfirmed: "업데이트 결과를 확인하지 못했어요. 설치된 버전을 확인한 뒤 다시 시도하세요.",
    incomplete: "바로가기를 만들지 못했어요. 설치 프로그램을 다시 실행하세요.",
    timed_out: "설치가 오래 걸려요. 설치 프로그램이 종료됐는지 확인한 뒤 다시 시도하세요.",
    unsaved: "변경 내용을 저장한 뒤 다시 시작하세요.",
    unavailable_platform: "처음 설치한 곳에서 tern을 업데이트하세요.",
    unavailable_not_bundled: mac_or(
        "tern.app으로 실행할 때만 업데이트할 수 있어요.",
        "처음 설치한 곳에서 tern을 업데이트하세요.",
    ),
    unavailable_not_released: "릴리스 빌드가 아니라서 자동으로 업데이트하지 않아요.",
    unavailable_unchecked: "tern의 서명을 확인하지 못했어요. tern을 종료하고 다시 열어 주세요.",
    unavailable_read_only: |folder| {
        format!(
            "{folder} 폴더에 쓸 수 없어요. 업데이트하려면 tern.app을 응용 프로그램 폴더로 옮기세요."
        )
    },

    reason_unreachable: "GitHub에 연결할 수 없어요. 인터넷 연결을 확인하세요.",
    reason_missing: "최신 릴리스에 아직 업데이트 파일이 없어요. 나중에 다시 시도하세요.",
    reason_status: |status| format!("GitHub가 {status} 오류로 응답했어요. 나중에 다시 시도하세요."),
    reason_too_large: "GitHub에서 릴리스에 적힌 것보다 큰 파일을 보냈어요.",
    reason_disk: |message| format!("다운받은 파일을 저장하지 못했어요. {message}"),
    reason_untrusted: "릴리스가 tern의 서명 확인을 통과하지 못해서 설치하지 않았어요.",
    reason_manifest: "릴리스의 업데이트 정보가 올바르지 않아요.",
    reason_changed_release: "확인하는 동안 새 릴리스가 나왔어요. 다시 시도하세요.",
    reason_digest: "다운받은 파일이 릴리스의 서명된 체크섬과 맞지 않아요.",
    reason_changed_download: "다운받은 파일이 바뀌었어요. 다시 다운받으세요.",
    reason_unpack: "다운받은 파일의 압축을 풀지 못했어요.",
    reason_contents: "다운받은 파일에 tern.app 말고 다른 것도 있어요.",
    reason_version: |found| format!("다운받은 앱은 릴리스와 버전이 달라요 ({found})."),
    reason_signature: "다운받은 앱에 tern 개발자의 서명이 없어요.",
    reason_unchecked: "macOS가 다운받은 앱을 끝까지 확인하지 못했어요. 다시 시도하세요.",
    reason_replace: |message| format!("tern.app을 바꾸지 못했어요. {message}"),
    reason_relaunch: "업데이트를 설치했지만 tern을 다시 시작하지 못했어요. tern을 종료하고 다시 열어 주세요.",
    reason_unavailable: "여기서는 업데이트할 수 없어요.",

    check: "업데이트 확인",
    checking_button: "확인 중…",
    download: "다운받기",
    downloading_button: "다운받는 중",
    restart: "다시 시작해서 업데이트",
    installing_button: "설치 중…",
    retry: "다시 시도",

    tip_available: |version| format!("tern {version} 다운받기"),
    tip_downloading: |version, percent| format!("tern {version} 다운받는 중 ({percent}%)"),
    tip_ready: |version| {
        format!("tern {version} 업데이트를 다운받았어요. 누르면 다시 시작해서 설치해요.")
    },
    tip_failed: "업데이트하지 못했어요. 누르면 다시 시도해요.",

    callout_available: "새 버전이 나왔어요",
    callout_downloaded: "새 버전을 다운받았어요",
    callout_dismiss: "닫기",

    confirm_title: |version| format!("다시 시작해서 tern {version} 업데이트를 설치할까요?"),
    confirm_body: |running| {
        format!(
            "현재 버전은 {running}이에요. 다시 시작하면 에이전트가 멈춰요. 진행 중인 작업이 없는지 먼저 확인하세요."
        )
    },
    authorize_package: "tern을 종료한 뒤 시스템에서 패키지 업데이트 권한을 요청해요.",
    confirm_ok: "다시 시작",
    later: "나중에",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_mac_is_told_about_the_app_bundle() {
        for locale in [Locale::English, Locale::Korean] {
            assert_eq!(
                text(locale).unavailable_not_bundled.contains("tern.app"),
                cfg!(target_os = "macos")
            );
        }
    }
}
