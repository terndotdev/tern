//! The Docker tab's text, in English and Korean: the tab, its containers
//! and compose projects, a container's log, and the docker CLI setting.
//! `docs/l10n.md` governs how it reads.

use gpui_kit::App;
use tern_docker::Elapsed as Uptime;
use tern_l10n::{Locale, by_platform};

/// The Docker tab's text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// The Docker tab's text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    /// The Docker tab, and the View menu item that shows or hides it.
    pub docker: &'static str,
    pub toggle_docker: &'static str,
    pub docker_not_found: &'static str,
    pub docker_not_found_body: &'static str,
    pub docker_choose_path: &'static str,
    pub docker_choose_prompt: &'static str,
    pub docker_get: &'static str,
    pub docker_start_failed: &'static str,
    pub docker_start_failed_body: &'static str,
    pub docker_not_running: &'static str,
    pub docker_not_running_body: &'static str,
    /// The local server's setup shows this word too, from `tern_connections_view::text`.
    pub docker_retry: &'static str,
    pub docker_loading_containers: &'static str,
    pub docker_no_containers: &'static str,
    pub docker_no_containers_body: &'static str,
    pub docker_other_containers: &'static str,
    pub docker_this_thread: &'static str,
    pub docker_start: &'static str,
    pub docker_stop: &'static str,
    pub docker_restart: &'static str,
    pub docker_remove: &'static str,
    pub docker_project_up: &'static str,
    pub docker_project_stop: &'static str,
    pub docker_project_down: &'static str,
    pub docker_copy_id: &'static str,
    pub docker_copy_name: &'static str,
    pub docker_copy_url: fn(&str) -> String,
    pub docker_running: &'static str,
    pub docker_starting: &'static str,
    pub docker_unhealthy: &'static str,
    pub docker_restarting: &'static str,
    pub docker_paused: &'static str,
    pub docker_created: &'static str,
    pub docker_exited: fn(Option<i64>) -> String,
    pub docker_dead: &'static str,
    pub docker_removing: &'static str,
    pub docker_uptime: fn(Uptime) -> String,
    pub docker_logs_of: fn(&str) -> String,
    pub docker_close_logs: &'static str,
    pub docker_log_empty: &'static str,
    pub docker_log_stopped: &'static str,
    pub docker_log_cut: &'static str,
    pub docker_remove_title: &'static str,
    pub docker_remove_body: fn(&str) -> String,
    pub docker_down_title: &'static str,
    pub docker_down_body: fn(&str) -> String,
    pub docker_take_down: &'static str,
    // The docker CLI setting; the words every CLI setting shows are under
    // the words other features show.
    pub setting_docker_cli: &'static str,
    pub setting_docker_cli_help: &'static str,
    pub setting_docker_cli_keywords: &'static str,
    pub docker_cli_found: fn(&str, &str, bool) -> String,
    pub docker_cli_none: &'static str,

    // Words other features show too.
    pub cancel: &'static str,
    pub remove: &'static str,
    pub close: &'static str,
    pub cli_automatic: &'static str,
    pub cli_checking: &'static str,
    pub cli_failed: fn(&str, &str) -> String,
    pub cli_missing: &'static str,
    pub cli_not_executable: &'static str,
    pub choose_ellipsis: &'static str,
    pub reset_to_automatic: &'static str,
}

static EN: Text = Text {
    docker: "Docker",
    toggle_docker: "Toggle Docker",
    docker_not_found: "Docker CLI not found",
    docker_not_found_body: by_platform(
        "tern runs the docker command line tool, and looks for it on PATH and where Docker Desktop, Homebrew, OrbStack and Rancher Desktop install it. Install Docker Desktop, or choose where docker is.",
        "tern runs the docker command line tool, and looks for it on PATH and where Docker Desktop and Rancher Desktop install it. Install Docker Desktop, or choose where docker is.",
        "tern runs the docker command line tool, and looks for it on PATH, in /usr/local/bin and where Rancher Desktop installs it. Install Docker Desktop, or choose where docker is.",
    ),
    docker_choose_path: "Choose Path…",
    docker_choose_prompt: "Choose the docker command line tool",
    docker_get: "Get Docker Desktop",
    docker_start_failed: "Couldn’t start the Docker tab",
    docker_start_failed_body: "Close other apps to free up resources, then retry.",
    docker_not_running: "Docker is not running",
    docker_not_running_body: by_platform(
        "Start Docker Desktop, Colima or OrbStack, then retry.",
        "Start Docker Desktop or Rancher Desktop, then retry.",
        "Start Docker Desktop or the Docker service, then retry.",
    ),
    docker_retry: "Retry",
    docker_loading_containers: "Loading containers…",
    docker_no_containers: "No containers",
    docker_no_containers_body: "Containers started with docker run or docker compose show here.",
    docker_other_containers: "Other containers",
    docker_this_thread: "This thread",
    docker_start: "Start",
    docker_stop: "Stop",
    docker_restart: "Restart",
    docker_remove: "Remove…",
    docker_project_up: "Start Project",
    docker_project_stop: "Stop Project",
    docker_project_down: "Take Project Down…",
    docker_copy_id: "Copy Container ID",
    docker_copy_name: "Copy Name",
    docker_copy_url: |url| format!("Copy {url}"),
    docker_running: "Running",
    docker_starting: "Starting",
    docker_unhealthy: "Unhealthy",
    docker_restarting: "Restarting",
    docker_paused: "Paused",
    docker_created: "Created",
    docker_exited: |code| match code {
        Some(code) => format!("Exited ({code})"),
        None => "Exited".into(),
    },
    docker_dead: "Dead",
    docker_removing: "Removing",
    docker_uptime: |elapsed| match elapsed {
        Uptime::Seconds(count) => format!("up {count}s"),
        Uptime::Minutes(count) => format!("up {count}m"),
        Uptime::Hours(count) => format!("up {count}h"),
        Uptime::Days(count) => format!("up {count}d"),
    },
    docker_logs_of: |name| format!("Logs of {name}"),
    docker_close_logs: "Close Logs",
    docker_log_empty: "No output yet.",
    docker_log_stopped: "The container stopped. Its log goes on when it starts again.",
    docker_log_cut: "Older output was dropped.",
    docker_remove_title: "Remove Container?",
    docker_remove_body: |name| {
        format!("Remove {name}? A running container is stopped first. Its volumes are kept.")
    },
    docker_down_title: "Take Project Down?",
    docker_down_body: |name| {
        format!(
            "Stop and remove the containers and networks of {name}? Its volumes and images are kept."
        )
    },
    docker_take_down: "Take Down",
    setting_docker_cli: "Docker CLI path",
    setting_docker_cli_help: by_platform(
        "The docker command the Docker tab runs. Leave it empty to look on PATH and where Docker Desktop, Homebrew, OrbStack and Rancher Desktop install it.",
        "The docker command the Docker tab runs. Leave it empty to look on PATH and where Docker Desktop and Rancher Desktop install it.",
        "The docker command the Docker tab runs. Leave it empty to look on PATH, in /usr/local/bin and where Rancher Desktop installs it.",
    ),
    setting_docker_cli_keywords: "docker cli path binary compose container",
    docker_cli_found: |version, path, running| {
        let engine = if running {
            ""
        } else {
            " Docker is not running."
        };
        format!("Docker {version} at {path}.{engine}")
    },
    docker_cli_none: "No docker command found. Install Docker Desktop, or choose where docker is.",

    // Words other features show too.
    cancel: "Cancel",
    remove: "Remove",
    close: "Close",
    cli_automatic: "Automatic",
    cli_checking: "Checking…",
    cli_failed: |path, error| format!("Cannot run {path}: {error}"),
    cli_missing: "there is no file there",
    cli_not_executable: "it is not a program",
    choose_ellipsis: "Choose…",
    reset_to_automatic: "Reset to Automatic",
};

static KO: Text = Text {
    docker: "Docker",
    toggle_docker: "Docker 보기/숨기기",
    docker_not_found: "Docker CLI를 찾을 수 없어요",
    docker_not_found_body: by_platform(
        "tern은 docker 명령줄 도구를 PATH와 Docker Desktop, Homebrew, OrbStack, Rancher Desktop의 설치 위치에서 찾아요. Docker Desktop을 설치하거나 docker 위치를 직접 선택하세요.",
        "tern은 docker 명령줄 도구를 PATH와 Docker Desktop, Rancher Desktop의 설치 위치에서 찾아요. Docker Desktop을 설치하거나 docker 위치를 직접 선택하세요.",
        "tern은 docker 명령줄 도구를 PATH와 /usr/local/bin, Rancher Desktop의 설치 위치에서 찾아요. Docker Desktop을 설치하거나 docker 위치를 직접 선택하세요.",
    ),
    docker_choose_path: "경로 선택…",
    docker_choose_prompt: "docker 명령줄 도구를 선택하세요",
    docker_get: "Docker Desktop 받기",
    docker_start_failed: "Docker 탭을 열지 못했어요",
    docker_start_failed_body: "다른 앱을 닫아 여유 메모리를 확보한 뒤 다시 시도하세요.",
    docker_not_running: "Docker가 실행 중이 아니에요",
    docker_not_running_body: by_platform(
        "Docker Desktop, Colima 또는 OrbStack을 실행한 뒤 다시 시도하세요.",
        "Docker Desktop이나 Rancher Desktop을 실행한 뒤 다시 시도하세요.",
        "Docker Desktop이나 Docker 서비스를 실행한 뒤 다시 시도하세요.",
    ),
    docker_retry: "다시 시도",
    docker_loading_containers: "컨테이너 불러오는 중…",
    docker_no_containers: "컨테이너가 없어요",
    docker_no_containers_body: "docker run이나 docker compose로 시작한 컨테이너가 여기에 나와요.",
    docker_other_containers: "다른 컨테이너",
    docker_this_thread: "이 스레드",
    docker_start: "시작",
    docker_stop: "중지",
    docker_restart: "재시작",
    docker_remove: "제거…",
    docker_project_up: "프로젝트 시작",
    docker_project_stop: "프로젝트 중지",
    docker_project_down: "프로젝트 컨테이너 제거…",
    docker_copy_id: "컨테이너 ID 복사",
    docker_copy_name: "이름 복사",
    docker_copy_url: |url| format!("{url} 복사"),
    docker_running: "실행 중",
    docker_starting: "시작 중",
    docker_unhealthy: "비정상",
    docker_restarting: "재시작 중",
    docker_paused: "일시 정지",
    docker_created: "생성됨",
    docker_exited: |code| match code {
        Some(code) => format!("종료됨 ({code})"),
        None => "종료됨".into(),
    },
    docker_dead: "중단됨",
    docker_removing: "제거 중",
    docker_uptime: |elapsed| match elapsed {
        Uptime::Seconds(count) => format!("{count}초째"),
        Uptime::Minutes(count) => format!("{count}분째"),
        Uptime::Hours(count) => format!("{count}시간째"),
        Uptime::Days(count) => format!("{count}일째"),
    },
    docker_logs_of: |name| format!("{name} 로그"),
    docker_close_logs: "로그 닫기",
    docker_log_empty: "아직 출력이 없어요.",
    docker_log_stopped: "컨테이너가 멈췄어요. 다시 시작하면 로그가 이어져요.",
    docker_log_cut: "오래된 출력은 지웠어요.",
    docker_remove_title: "컨테이너를 제거할까요?",
    docker_remove_body: |name| {
        format!("{name}을(를) 제거할까요? 실행 중이면 먼저 중지해요. 볼륨은 그대로 남아요.")
    },
    docker_down_title: "프로젝트 컨테이너를 제거할까요?",
    docker_down_body: |name| {
        format!(
            "{name}의 컨테이너와 네트워크를 중지하고 제거할까요? 볼륨과 이미지는 그대로 남아요."
        )
    },
    docker_take_down: "제거",
    setting_docker_cli: "Docker CLI 경로",
    setting_docker_cli_help: by_platform(
        "Docker 탭에서 실행할 docker 명령의 위치예요. 비워 두면 PATH와 Docker Desktop, Homebrew, OrbStack, Rancher Desktop 설치 위치에서 찾아요.",
        "Docker 탭에서 실행할 docker 명령의 위치예요. 비워 두면 PATH와 Docker Desktop, Rancher Desktop 설치 위치에서 찾아요.",
        "Docker 탭에서 실행할 docker 명령의 위치예요. 비워 두면 PATH와 /usr/local/bin, Rancher Desktop 설치 위치에서 찾아요.",
    ),
    setting_docker_cli_keywords: "도커 docker cli 경로 compose 컨테이너",
    docker_cli_found: |version, path, running| {
        let engine = if running {
            ""
        } else {
            " Docker는 실행 중이 아니에요."
        };
        format!("{path}에서 Docker {version}을 찾았어요.{engine}")
    },
    docker_cli_none: "docker 명령을 찾지 못했어요. Docker Desktop을 설치하거나 docker 위치를 직접 선택하세요.",

    // Words other features show too.
    cancel: "취소",
    remove: "제거",
    close: "닫기",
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
    fn docker_help_names_only_what_runs_on_this_system() {
        for locale in [Locale::English, Locale::Korean] {
            let t = text(locale);
            for line in [
                t.docker_not_found_body,
                t.docker_not_running_body,
                t.setting_docker_cli_help,
            ] {
                // OrbStack runs only on a Mac.
                assert_eq!(
                    line.contains("OrbStack"),
                    cfg!(target_os = "macos"),
                    "{line}"
                );
            }
        }
    }
}
