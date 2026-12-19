//! The Git CLI path setting under Integrations: the path as typed, the `git`
//! it finds, and choosing one.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use tern_core::cli::CheckError;
use tern_ui::look::{self, PathSetting};

use crate::prefs;
use crate::text::t;

/// Asks for the `git` CLI to run, and keeps the one chosen.
pub fn choose(cx: &mut App) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(t(cx).git_choose_prompt.into()),
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = paths.await else {
            return;
        };
        if let Some(path) = paths.first() {
            let path = path.to_string_lossy().into_owned();
            cx.update(|cx| prefs::set_git_cli(Some(path), cx));
        }
    })
    .detach();
}

/// What checking the `git` CLI found.
enum GitCheck {
    Checking,
    /// Its path and version.
    Found(String, String),
    Failed(String, CheckError),
    /// Nothing chosen, and nothing found automatically.
    NotFound,
}

/// The setting, over the path in [`prefs`].
pub struct GitCliSetting {
    /// The `git` CLI path, as typed.
    path: Entity<InputState>,
    /// The setting the `git` CLI was last checked for.
    checked: Option<Option<String>>,
    check: GitCheck,
    _check_task: Option<Task<()>>,
    _changes: [Subscription; 2],
}

impl GitCliSetting {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(cx).cli_automatic)
                .default_value(prefs::get(cx).git_cli.unwrap_or_default())
        });
        // The typed path is kept once the user is done with it.
        let typing = cx.subscribe(&path, |_, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let value = input.read(cx).value().to_string();
                prefs::set_git_cli(Some(value), cx);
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
            check: GitCheck::Checking,
            _check_task: None,
            _changes: [typing, changed],
        };
        setting.check(window, cx);
        setting
    }

    /// Checks the `git` CLI the setting names, or the one found
    /// automatically, unless it was checked already. A path chosen from the
    /// Source Control tab shows in the field.
    fn check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = prefs::get(cx).git_cli;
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
        self.check = GitCheck::Checking;
        let check = cx.background_spawn(async move {
            let path = match chosen {
                Some(chosen) => tern_git::cli::chosen_path(&chosen),
                None => tern_git::cli::locate(None),
            };
            let Some(path) = path else {
                return GitCheck::NotFound;
            };
            let shown = path.to_string_lossy().into_owned();
            match tern_git::cli::check(&path) {
                Ok(version) => GitCheck::Found(shown, version),
                Err(error) => GitCheck::Failed(shown, error),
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

impl Render for GitCliSetting {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let theme = cx.theme();
        let status: (SharedString, Hsla) = match &self.check {
            GitCheck::Checking => (t.cli_checking.into(), theme.muted_foreground),
            GitCheck::Found(path, version) => (
                (t.git_cli_found)(version, path).into(),
                theme.muted_foreground,
            ),
            GitCheck::Failed(path, error) => {
                let error = match error {
                    CheckError::Missing => t.cli_missing,
                    CheckError::NotExecutable => t.cli_not_executable,
                    CheckError::Failed(error) => error.as_str(),
                };
                ((t.cli_failed)(path, error).into(), theme.danger)
            }
            GitCheck::NotFound => (t.git_cli_none.into(), theme.warning),
        };
        look::path_setting(
            PathSetting {
                id: "git-cli",
                label: t.setting_git_cli,
                help: t.setting_git_cli_help,
                input: &self.path,
                chosen: prefs::get(cx).git_cli.is_some(),
                choose: (t.choose_ellipsis, choose),
                reset: (t.reset_to_automatic, |cx| prefs::set_git_cli(None, cx)),
                status,
            },
            cx,
        )
    }
}
