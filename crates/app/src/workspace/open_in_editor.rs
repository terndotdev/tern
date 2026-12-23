//! Opening the file the panel shows in an editor on the server that read
//! it, as upstream's `OpenInPicker` does from a file preview. The editor the
//! user chose last is kept in tern's prefs.

use std::rc::Rc;

use tern_conversation::open_in;
use tern_core::RpcError;
use tern_core::paths;
use tern_protocol::editor::OPEN_IN_EDITOR;

use super::*;

impl Workspace {
    /// The header's editor control for `panel`, when the server that read
    /// it reports editors. A server tern no longer follows has none.
    pub(super) fn file_open_in(
        &self,
        panel: &FilePanel,
        cx: &mut Context<Self>,
    ) -> Option<file_panel::OpenIn> {
        let source = panel.source()?;
        let config = self
            .servers
            .get(&ServerKey(source.server.clone()))?
            .config
            .as_ref()?;
        let editors = open_in::options(&config.available_editors);
        let preferred = open_in::preferred(prefs::get(cx).last_editor.as_deref(), &editors)?;
        Some(file_panel::OpenIn {
            editors,
            preferred,
            can_reveal: config.reveal_in_file_manager,
            choose: Rc::new(prefs::set_last_editor),
        })
    }

    /// Opens the file in the tab that shows in the preferred editor, on the
    /// line the cursor is on, through the server that read it. Its refusal
    /// shows as the workspace's error.
    pub(super) fn open_in_editor(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.active_file() else {
            return;
        };
        let Some(control) = self.file_open_in(panel, cx) else {
            return;
        };
        let editor = control.preferred;
        if !open_in::can_open(editor, control.can_reveal) {
            return;
        }
        let Some(source) = panel.source() else {
            return;
        };
        let Some(server) = self.servers.get(&ServerKey(source.server.clone())) else {
            return;
        };
        let line = panel.cursor_line(cx).or(panel.line);
        // A path the server sent relative to the folder opens in it, not in
        // the server's own working folder.
        let path = if paths::is_absolute(&panel.path) {
            panel.path.to_string()
        } else {
            paths::join(&source.cwd, &panel.path)
        };
        let input = open_in::launch_input(editor, &path, line, Some(&source.cwd));
        let name = panel.name().to_string();
        let answer: tokio::sync::oneshot::Receiver<Result<serde_json::Value, RpcError>> =
            server.backend.call(OPEN_IN_EDITOR, input);
        // Upstream keeps the choice whether or not the editor opens.
        prefs::set_last_editor(editor.id, cx);
        cx.spawn(async move |this, cx| {
            let result = answer.await.unwrap_or(Err(RpcError::Interrupted));
            let Err(error) = result else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let label = file_panel::editor_label(editor, cx);
                let message = file_panel::open_in_refusal(&error, label, &name, cx);
                this.error = Some(message.into());
                cx.notify();
            });
        })
        .detach();
    }
}
