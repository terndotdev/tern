//! The kinds of tab the tool panel has a size of its own for.

use tern_core::panel::{PanelTab, ToolTab};

/// What a tab shows, as far as the panel's size goes: a web page wants more
/// room than a terminal. Tabs of one kind share a size, so going from one file
/// to another does not move the panel's edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TabKind {
    /// A file's own tab and the Files tabs.
    Files,
    Browser,
    Changes,
    Search,
    SourceControl,
    PullRequest,
    Terminals,
    /// Side chats and subagents, a new one among them.
    Conversations,
    /// The devices and the Mac app.
    Screens,
    /// The tools of a device that floats, which are a narrow column.
    DeviceTools,
    Docker,
}

impl TabKind {
    const ALL: [Self; 11] = [
        Self::Files,
        Self::Browser,
        Self::Changes,
        Self::Search,
        Self::SourceControl,
        Self::PullRequest,
        Self::Terminals,
        Self::Conversations,
        Self::Screens,
        Self::DeviceTools,
        Self::Docker,
    ];

    pub fn of(tab: &PanelTab) -> Self {
        match tab {
            PanelTab::File(_) | PanelTab::Files(_) | PanelTab::Tool(ToolTab::Explorer) => {
                Self::Files
            }
            PanelTab::Preview(_) => Self::Browser,
            PanelTab::Tool(ToolTab::Changes) => Self::Changes,
            PanelTab::Tool(ToolTab::Search) => Self::Search,
            PanelTab::Tool(ToolTab::SourceControl) => Self::SourceControl,
            PanelTab::Tool(ToolTab::PullRequest) => Self::PullRequest,
            PanelTab::Terminal(_) => Self::Terminals,
            PanelTab::SideChat(_) | PanelTab::Subagent(_) | PanelTab::NewSubagent => {
                Self::Conversations
            }
            PanelTab::Device { .. } | PanelTab::MacApp | PanelTab::Tool(ToolTab::Device) => {
                Self::Screens
            }
            PanelTab::DeviceTools => Self::DeviceTools,
            PanelTab::Tool(ToolTab::Docker) => Self::Docker,
        }
    }

    /// The name the settings file has for it.
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Browser => "browser",
            Self::Changes => "changes",
            Self::Search => "search",
            Self::SourceControl => "sourceControl",
            Self::PullRequest => "pullRequest",
            Self::Terminals => "terminals",
            Self::Conversations => "conversations",
            Self::Screens => "screens",
            Self::DeviceTools => "deviceTools",
            Self::Docker => "docker",
        }
    }

    pub(super) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.key() == key)
    }
}
