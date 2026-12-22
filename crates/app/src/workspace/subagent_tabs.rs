//! Subagents beside their thread: a row of the thread panel's Agents
//! section opens its subagent as a tab of the panel, in the same
//! conversation and composer the side chat uses, while the main view keeps
//! the thread. This departs from upstream, which opens the subagent's
//! thread in the main view (`docs/ui.md`, "Lineage").

use gpui_kit::component::button::Button;
use tern_core::panel::PanelTab;
use tern_ui::look::Lucide;

use super::thread_panel::stop_subagent_label;
use super::*;

#[cfg(test)]
mod tests;

impl Workspace {
    /// Shows `child`, a subagent of the thread on screen, in a tab of the
    /// panel, or the tab it has open already.
    pub(super) fn open_subagent_tab(&mut self, child: ThreadId, cx: &mut Context<Self>) {
        self.panel
            .tabs
            .open(PanelTab::Subagent(child), &prefs::get(cx).panel_tools);
        self.sync_beside_view(cx);
        cx.notify();
    }

    /// Opens `child`, a subagent of the thread on screen, in the main view
    /// in the thread's place, as upstream opens it.
    fn open_subagent_in_main_view(&mut self, child: ThreadId, cx: &mut Context<Self>) {
        let title = self.subagent_summary(&child, cx).title;
        let parent = self.listed_parent();
        self.select(Some(child), cx);
        if self.selected_thread().is_none() {
            self.panel.opened_from = parent;
        }
        self.opened_subagent_title = Some(title);
    }

    /// The driver whose logo marks `tab` in the panel's strip: for a
    /// subagent, the provider that runs it, as its row in the Agents section
    /// picks it, and for a new one, the provider of the model its composer
    /// picked. `None` for another tab, or when the provider is not known,
    /// which keep the icon of their kind.
    pub(super) fn tab_driver(&self, tab: &PanelTab, cx: &App) -> Option<String> {
        match tab {
            PanelTab::Subagent(child) => self.subagent_summary(child, cx).driver,
            PanelTab::NewSubagent => {
                let parent = self.selected.clone()?;
                let (model, _, _) = self.current_settings(&Target::NewSubagent(parent))?;
                let instance = model.0.get("instanceId")?.as_str()?;
                tern_providers_interface::instances::listed(instance, self.providers())?
                    .driver
                    .clone()
            }
            _ => None,
        }
    }

    /// The tab whose conversation the one beside the thread shows: the
    /// tab of the thread it has open, or the new subagent's while it starts
    /// one of the thread on screen.
    fn beside_shown(&self, cx: &App) -> Option<PanelTab> {
        let view = self.side_view.read(cx);
        if let Some(thread) = view.open_thread() {
            return self
                .panel
                .tabs
                .tabs()
                .iter()
                .find(|tab| tab.thread() == Some(thread))
                .cloned();
        }
        view.subagent_draft_parent()
            .filter(|parent| self.selected.as_ref() == Some(*parent))
            .map(|_| PanelTab::NewSubagent)
    }

    /// Points the conversation beside the thread at the tab that shows one:
    /// a side chat's or a subagent's thread, as the shell lists it and in
    /// its folder, or a new subagent of the thread on screen.
    pub(super) fn sync_beside_view(&mut self, cx: &mut Context<Self>) {
        let current = self.beside_shown(cx);
        let beside = self.panel.tabs.beside(current.as_ref());
        // A new subagent is named after the thread it starts from.
        let parent = (beside == Some(PanelTab::NewSubagent))
            .then(|| self.selected_thread())
            .flatten()
            .map(|parent| (parent.id.clone(), SharedString::from(parent.title.clone())));
        self.beside_target = match (&beside, &parent) {
            (Some(PanelTab::Subagent(child)), _) => Some(Target::Thread(child.clone())),
            (_, Some((parent, _))) => Some(Target::NewSubagent(parent.clone())),
            _ => None,
        };
        let shell = active_shell(&self.servers);
        let thread = beside.as_ref().and_then(PanelTab::thread).cloned();
        let row = thread
            .as_ref()
            .and_then(|thread| shell.threads.iter().find(|row| &row.id == thread))
            .cloned();
        let folder = row
            .as_ref()
            .and_then(|row| tern_core::menus::thread_folder(row, &shell.projects))
            .map(str::to_owned)
            .or_else(|| self.thread_folder());
        let opened = self.side_view.update(cx, |view, cx| {
            let opened = view.open_thread() != thread.as_ref();
            match parent {
                Some((parent, title)) => view.start_subagent_draft(parent, title, cx),
                None if thread.is_none() => view.clear(cx),
                None if opened => view.open(thread.clone(), cx),
                None => {}
            }
            view.set_folder(folder, cx);
            view.set_shell_thread(row, cx);
            opened
        });
        if opened && let Some(backend) = self.backend() {
            backend.open_side_thread(thread);
        }
    }

    /// Follows the tab that shows as it changes, which the panel's strip
    /// and its tabs' close buttons change without telling.
    pub(super) fn follow_beside_tab(&mut self, cx: &mut Context<Self>) {
        let current = self.beside_shown(cx);
        let wanted = self.panel.tabs.beside(current.as_ref());
        // What it shows without a tab, as a thread whose tab closed, goes.
        let view = self.side_view.read(cx);
        let stale = current.is_none()
            && (view.open_thread().is_some() || view.subagent_draft_parent().is_some());
        if wanted != current || stale {
            self.sync_beside_view(cx);
        }
    }

    /// The subagent's tab: a header with its title, its status and what
    /// can be done with it, over its conversation.
    pub(super) fn render_subagent_tab(
        &self,
        child: &ThreadId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let summary = self.subagent_summary(child, cx);
        let strings = t(cx);
        let theme = cx.theme();
        let status = summary.status.map(|status| {
            div()
                .flex_none()
                .text_xs()
                .text_color(if summary.failed {
                    theme.danger
                } else {
                    theme.muted_foreground
                })
                .child(status)
        });
        let stop = summary.stop.map(|command| {
            Button::new("stop-subagent-tab")
                .ghost()
                .xsmall()
                .icon(Icon::new(Lucide::Square).size_3().text_color(theme.danger))
                .tooltip(stop_subagent_label(self.locale))
                .on_click(cx.listener(move |this, _, _, cx| this.send(command.clone(), cx)))
        });
        let main_view = {
            let child = child.clone();
            Button::new("open-subagent-in-main-view")
                .ghost()
                .xsmall()
                .icon(Icon::new(Lucide::SquareArrowOutUpRight).size_3p5())
                .tooltip(strings.open_subagent_in_main_view)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.focus_handle.focus(window, cx);
                    this.open_subagent_in_main_view(child.clone(), cx);
                }))
        };
        let close = {
            let tab = PanelTab::Subagent(child.clone());
            Button::new("close-subagent-tab")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Close).size_3p5())
                .tooltip(strings.close_subagent)
                .on_click(cx.listener(move |this, _, _, cx| this.close_panel_tab(&tab, cx)))
        };
        let header = h_flex()
            .h(px(36.))
            .flex_none()
            .items_center()
            .gap_1p5()
            .pl_3()
            .pr_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_none()
                    .child(tern_providers_view::usage::provider_icon(
                        summary.driver.as_deref(),
                        14.,
                        cx,
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .font_medium()
                    .child(summary.title),
            )
            .children(status)
            .child(
                h_flex()
                    .flex_none()
                    .children(stop)
                    .child(main_view)
                    .child(close),
            );
        v_flex()
            .size_full()
            .child(header)
            .child(div().flex_1().min_h_0().child(self.side_view.clone()))
            .into_any_element()
    }
}
