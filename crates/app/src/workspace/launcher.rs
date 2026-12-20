//! The panel's launcher, which `tern_panel_view::launcher` draws in the
//! empty panel and as the "+" menu: the names of the surfaces it offers,
//! which belong to the features that open them.

use tern_core::panel::ToolTab;
use tern_core::panel::launcher::Surface;

use super::*;

pub(super) use tern_panel_view::launcher::{CONTEXT, Launcher, Open, Style};

/// The surface's name: upstream's where upstream has it, else the name of
/// its tab.
pub(super) fn label(surface: Surface, cx: &App) -> &'static str {
    let t = tern_panel_view::text::t(cx);
    match surface {
        Surface::Browser => tern_preview_view::text::t(cx).browser,
        Surface::Terminal => tern_terminal_view::text::t(cx).terminal,
        Surface::Subagent => t.surface_subagent,
        Surface::Tool(ToolTab::Explorer) => t.surface_files,
        Surface::Tool(ToolTab::Search) => tern_search_view::text::t(cx).search,
        Surface::Tool(ToolTab::Changes) => t.surface_diff,
        Surface::Tool(ToolTab::SourceControl) => git_text(cx).source_control,
        Surface::Tool(ToolTab::PullRequest) => t.surface_pull_request,
        Surface::Tool(ToolTab::Device) => t.surface_emulator,
        Surface::Tool(ToolTab::Docker) => tern_docker_view::text::t(cx).docker,
        Surface::MacApp => tern_devices_view::text::t(cx).mac_app.tab,
    }
}
