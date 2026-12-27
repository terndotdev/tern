//! The Node path setting under Local server: the path as typed, the Node it
//! finds to run tern's server, and choosing one.

use std::path::Path;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use tern_connections::node::{self, Found, NoNode, NodeError};
use tern_core::cli::CheckError;
use tern_core::dirs;
use tern_ui::look::{self, PathSetting};

use crate::prefs;
use crate::text::{Text, t};

/// Asks for the node command and keeps the one chosen.
fn choose(cx: &mut App) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(t(cx).node_choose_prompt.into()),
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = paths.await else {
            return;
        };
        if let Some(path) = paths.first() {
            let path = path.to_string_lossy().into_owned();
            cx.update(|cx| prefs::set_node_path(Some(path), cx));
        }
    })
    .detach();
}

/// What looking for Node came to, or `None` while tern looks.
type NodeCheck = Option<Result<Found, NoNode>>;

/// Why a Node at a path does not do, in words.
pub(crate) fn unfit(path: &Path, error: &NodeError, t: &Text) -> String {
    let path = dirs::shown(path);
    match error {
        NodeError::TooOld(version) => (t.node_too_old)(version, &path),
        NodeError::Check(CheckError::Missing) => (t.cli_failed)(&path, t.cli_missing),
        NodeError::Check(CheckError::NotExecutable) => (t.cli_failed)(&path, t.cli_not_executable),
        NodeError::Check(CheckError::Failed(error)) => (t.cli_failed)(&path, error),
    }
}

/// The setting, over the path in [`prefs`].
pub struct NodeSetting {
    /// The Node path, as typed.
    path: Entity<InputState>,
    /// The Node setting as last checked.
    checked: Option<Option<String>>,
    check: NodeCheck,
    _check_task: Option<Task<()>>,
    _changes: [Subscription; 3],
}

impl NodeSetting {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(cx).cli_automatic)
                .default_value(prefs::get(cx).node_path.unwrap_or_default())
        });
        // The typed path is kept once the user is done with it.
        let typing = cx.subscribe(&path, |_, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let value = input.read(cx).value().to_string();
                prefs::set_node_path(Some(value), cx);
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
        // The user may have installed Node outside tern meanwhile. A path
        // being typed stays as it is.
        let returned = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() && matches!(this.check, Some(Err(_))) {
                this.look(cx);
            }
        });
        let mut setting = Self {
            path,
            checked: None,
            check: None,
            _check_task: None,
            _changes: [typing, changed, returned],
        };
        setting.check(window, cx);
        setting
    }

    /// Checks the Node the setting names, or the one found automatically,
    /// unless it was checked already.
    fn check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = prefs::get(cx).node_path;
        if self.checked.as_ref() == Some(&chosen) {
            return;
        }
        self.checked = Some(chosen.clone());
        let typed = self.path.read(cx).value().to_string();
        if typed.trim() != chosen.as_deref().unwrap_or_default() {
            let value = chosen.unwrap_or_default();
            self.path
                .update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.check = None;
        self.look(cx);
        cx.notify();
    }

    /// Looks for the Node, showing what the last look came to until then.
    fn look(&mut self, cx: &mut Context<Self>) {
        let chosen = prefs::get(cx).node_path;
        let check = cx.background_spawn(async move { node::find(chosen.as_deref()) });
        self._check_task = Some(cx.spawn(async move |this, cx| {
            let result = check.await;
            let _ = this.update(cx, |this, cx| {
                this.check = Some(result);
                cx.notify();
            });
        }));
    }
}

impl Render for NodeSetting {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let theme = cx.theme();
        let status: (SharedString, Hsla) = match &self.check {
            None => (t.cli_checking.into(), theme.muted_foreground),
            Some(Ok(Found { path, version })) => {
                let found = (t.node_found)(version, &dirs::shown(path));
                (found.into(), theme.muted_foreground)
            }
            Some(Err(NoNode::Unfit(path, error))) => (unfit(path, error, t).into(), theme.danger),
            Some(Err(NoNode::NotFound)) => (t.node_none.into(), theme.warning),
        };
        look::path_setting(
            PathSetting {
                id: "node",
                label: t.setting_node,
                help: t.setting_node_help,
                input: &self.path,
                chosen: prefs::get(cx).node_path.is_some(),
                choose: (t.choose_ellipsis, choose),
                reset: (t.reset_to_automatic, |cx| prefs::set_node_path(None, cx)),
                status,
            },
            cx,
        )
    }
}
