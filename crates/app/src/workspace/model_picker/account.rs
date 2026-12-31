//! Asks before a pick moves a thread to another Google account or Codex home,
//! as [`tern_providers::account_switch`] decides it, with the dialog of
//! [`tern_providers_view::account_switch`].
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use std::rc::Rc;

use tern_providers::account_switch::{Pick, Switch, Unverified};
use tern_providers_view::account_switch as view;

use super::*;

/// The thread a confirmed switch changes and the server it was checked on.
#[derive(PartialEq)]
struct Checked {
    server: ServerKey,
    thread: ThreadId,
    revision: u64,
    switch: Switch,
}

struct Pending {
    checked: Checked,
    choice: ModelChoice,
    backend: Backend,
    session: Option<tern_backend::Session>,
}

impl Pending {
    fn valid(&self, this: &Workspace, cx: &App) -> bool {
        this.servers.active().is_some_and(|s| s.backend.same_backend(&self.backend))
            // The recorder in workspace tests has no socket.
            && self.session.as_ref().map_or(cfg!(test), tern_backend::Session::is_connected)
            && matches!(this.account_switch(&self.checked.thread, &self.choice, cx), Ok(Some(current)) if current == self.checked)
    }
}

impl Workspace {
    /// Hands `read` a pick of `choice` in the thread `id` to check.
    fn read_pick<T>(
        &self,
        id: &ThreadId,
        choice: &ModelChoice,
        cx: &App,
        read: impl FnOnce(&Pick) -> T,
    ) -> T {
        let settings = self.current_settings(&Target::Thread(id.clone()));
        let server = self.servers.active();
        let view = self.view_of(id, cx);
        read(&Pick {
            choice,
            selection: settings.as_ref().map(|(selection, _, _)| selection),
            conversation: view.read(cx).conversation_for(id),
            config: server.and_then(|server| server.config.as_ref()),
            models: &self.models,
            connected: server.is_some_and(|server| server.status == ConnectionStatus::Connected),
        })
    }

    pub(super) fn needs_account_check(
        &self,
        id: &ThreadId,
        choice: &ModelChoice,
        cx: &App,
    ) -> bool {
        self.read_pick(id, choice, cx, |pick| pick.needs_check())
    }

    /// The change of account that picking `choice` asks to confirm, if any.
    fn account_switch(
        &self,
        id: &ThreadId,
        choice: &ModelChoice,
        cx: &App,
    ) -> Result<Option<Checked>, Unverified> {
        // Only a thread a composer on screen sends to can be checked.
        let target = Target::Thread(id.clone());
        if ![Pane::Main, Pane::Beside]
            .into_iter()
            .any(|pane| self.settings_target_in(pane).as_ref() == Some(&target))
        {
            return Err(Unverified);
        }
        let Some(switch) = self.read_pick(id, choice, cx, |pick| pick.switch())? else {
            return Ok(None);
        };
        Ok(Some(Checked {
            server: self.servers.active_key().ok_or(Unverified)?.clone(),
            thread: id.clone(),
            revision: self
                .servers
                .active()
                .ok_or(Unverified)?
                .settings_revision
                .get(),
            switch,
        }))
    }

    pub(super) fn confirm_account_switch(
        &mut self,
        id: &ThreadId,
        choice: &ModelChoice,
        cx: &mut Context<Self>,
    ) -> bool {
        let retry = tern_providers_view::text::text(self.state.locale())
            .account_switch
            .retry;
        let checked = match self.account_switch(id, choice, cx) {
            Ok(None) => return false,
            Ok(Some(checked)) => checked,
            Err(Unverified) => {
                self.notice = Some(retry.into());
                cx.notify();
                return true;
            }
        };
        let Some(backend) = self.backend().cloned() else {
            return true;
        };
        let pending = Rc::new(Pending {
            checked,
            choice: choice.clone(),
            session: backend.session(),
            backend,
        });
        let workspace = cx.weak_entity();
        let handle = self.door.window();
        cx.defer(move |cx| {
            let _ = handle.update(cx, move |_, window, cx| {
                // The picker popover otherwise paints over the alert. Its host
                // can still be borrowed while handling the original key or click.
                let ready = workspace.update(cx, |this, cx| {
                    if !pending.valid(this, cx) {
                        this.notice = Some(retry.into());
                        cx.notify();
                        return false;
                    }
                    this.set_model_picker_open(false, window, cx);
                    true
                });
                if !matches!(ready, Ok(true)) {
                    return;
                }
                let asked = pending.clone();
                view::confirm(
                    &asked.choice,
                    move |cx| {
                        let _ = workspace.update(cx, |this, cx| {
                            if pending.valid(this, cx) {
                                this.apply_model_choice(
                                    Target::Thread(pending.checked.thread.clone()),
                                    &pending.choice,
                                    cx,
                                );
                            } else {
                                this.notice = Some(retry.into());
                                cx.notify();
                            }
                        });
                    },
                    window,
                    cx,
                );
            });
        });
        true
    }
}
