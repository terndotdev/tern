//! What the window needs GPUI for, apart from what it knows
//! (docs/state.md, "Views and the window").

use tern_git::cli::Located;

mod chrome;
mod conversations;
mod devices;
mod modals;
mod pages;
mod panels;
mod pickers;
mod pictures;
mod terminals;

pub(crate) use chrome::{Chrome, Sidebar};
pub(crate) use conversations::Conversations;
pub(crate) use devices::{Devices, ShownDevice};
pub(crate) use modals::{Files, Modals};
pub(crate) use pages::{Before, PageView, Pages};
pub(crate) use panels::{PanelViews, Panels};
pub(crate) use pickers::Pickers;
pub(crate) use pictures::Pictures;
pub(crate) use terminals::Terminals;

pub(crate) struct Stage {
    pub(crate) chrome: Chrome,
    pub(crate) conversations: Conversations,
    pub(crate) pages: Pages,
    pub(crate) pickers: Pickers,
    pub(crate) panels: Panels,
    pub(crate) devices: Devices,
    pub(crate) terminals: Terminals,
    /// The `git` CLI of this computer. It is looked for on the disk as it is first
    /// needed, which the state does not do.
    pub(crate) git_cli: Located,
    pub(crate) modals: Modals,
}
