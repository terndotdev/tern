//! The Docker CLI path setting under Integrations: the path as typed, the
//! `docker` it finds, and choosing one.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use tern_core::cli::CheckError;
use tern_docker::{self as docker, Version};
use tern_ui::look::{self, PathSetting};

use crate::docker_panel::choose_cli;
use crate::prefs;
use crate::text::t;

/// What checking the Docker CLI found.
enum DockerCheck {
    Checking,
    Found(String, Version),
    Failed(String, CheckError),
    /// Nothing chosen, and nothing found automatically.
    NotFound,
}

/// The setting, over the path in [`prefs`].
pub struct DockerCliSetting {
    /// The Docker CLI path, as typed.
    path: Entity<InputState>,
    /// The setting the Docker CLI was last checked for.
    checked: Option<Option<String>>,
    check: DockerCheck,
    _check_task: Option<Task<()>>,
    _changes: [Subscription; 2],
}

impl DockerCliSetting {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(cx).cli_automatic)
                .default_value(prefs::get(cx).docker_cli.unwrap_or_default())
        });
        // The typed path is kept once the user is done with it.
        let typing = cx.subscribe(&path, |_, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let value = input.read(cx).value().to_string();
                prefs::set_docker_cli(Some(value), cx);
            }
        });
        // A path chosen elsewhere shows here at once, in its language.
        let changed = cx.observe_global_in::<prefs::Prefs>(window, |this, window, cx| {
            let automatic = t(cx).cli_automatic;
            this.path
                .update(cx, |input, cx| input.set_placeholder(automatic, window, cx));
            this.check(window, cx);
            cx.notify();
        });
        let mut setting = Self {
            path,
            checked: None,
            check: DockerCheck::Checking,
            _check_task: None,
            _changes: [typing, changed],
        };
        setting.check(window, cx);
        setting
    }

    /// Checks the Docker CLI the setting names, or the one found
    /// automatically, unless it was checked already. A path set elsewhere,
    /// such as from the Docker tab, shows in the field.
    fn check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = prefs::get(cx).docker_cli;
        if self.checked.as_ref() == Some(&chosen) {
            return;
        }
        self.checked = Some(chosen.clone());
        let typed = self.path.read(cx).value().to_string();
        if typed.trim() != chosen.as_deref().unwrap_or_default() {
            let value = chosen.clone().unwrap_or_default();
            self.path
                .update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.check = DockerCheck::Checking;
        let check = cx.background_spawn(async move {
            let path = match chosen {
                Some(chosen) => {
                    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
                    docker::binary_candidates(Some(&chosen), None, home.as_deref())
                        .into_iter()
                        .next()
                }
                None => tern_docker::cli::locate(None),
            };
            let Some(path) = path else {
                return DockerCheck::NotFound;
            };
            let shown = path.to_string_lossy().into_owned();
            match tern_docker::cli::check(&path) {
                Ok(version) => DockerCheck::Found(shown, version),
                Err(error) => DockerCheck::Failed(shown, error),
            }
        });
        self._check_task = Some(cx.spawn(async move |this, cx| {
            let result = check.await;
            let _ = this.update(cx, |this, cx| {
                this.check = result;
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for DockerCliSetting {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let theme = cx.theme();
        let chosen = prefs::get(cx).docker_cli.is_some();
        let (status, color): (SharedString, Hsla) = match &self.check {
            DockerCheck::Checking => (t.cli_checking.into(), theme.muted_foreground),
            DockerCheck::Found(path, version) => (
                (t.docker_cli_found)(&version.client, path, version.server.is_some()).into(),
                theme.muted_foreground,
            ),
            DockerCheck::Failed(path, error) => {
                let error = match error {
                    CheckError::Missing => t.cli_missing,
                    CheckError::NotExecutable => t.cli_not_executable,
                    CheckError::Failed(error) => error.as_str(),
                };
                ((t.cli_failed)(path, error).into(), theme.danger)
            }
            DockerCheck::NotFound => (t.docker_cli_none.into(), theme.warning),
        };
        look::path_setting(
            PathSetting {
                id: "docker-cli",
                label: t.setting_docker_cli,
                help: t.setting_docker_cli_help,
                input: &self.path,
                chosen,
                choose: (t.choose_ellipsis, choose_cli),
                reset: (t.reset_to_automatic, |cx| prefs::set_docker_cli(None, cx)),
                status: (status, color),
            },
            cx,
        )
    }
}
