//! The browser preview, as upstream's preview panel
//! (`apps/web/src/components/preview`): a web page in a tab of the panel
//! beside the conversation, for a local dev server, an HTML file the agent
//! made, a diagram, a chart or a prototype.
//!
//! This crate is the part every platform shares: what the address bar
//! opens (`address`), which navigations a page may make (`navigation`), a
//! tab's state over its web view (`session`), what opens when a page asks for
//! another window or tab (`opening`), find in page (`find`), why a
//! load failed (`failure`), where a web link from the conversation opens
//! (`links`), when a page that is open shows again instead (`reopen`), the
//! local servers the tab offers (`servers`, `discovery`), what an agent asks
//! of a tab (`automation`), where the wheel over a page in the conversation
//! goes (`wheel`), and the boundary each platform's web view plugs into
//! (`host`).

pub mod access;
pub mod address;
pub mod automation;
pub mod discovery;
pub mod failure;
pub mod find;
pub mod host;
pub mod links;
pub mod navigation;
pub mod opening;
pub mod page;
pub mod profiles;
pub mod reopen;
pub mod servers;
pub mod session;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod wheel;
