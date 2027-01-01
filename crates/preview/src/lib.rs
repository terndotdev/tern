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
//! (`host`). A browser has no web view to put in a tab, so its build leaves out
//! what needs one or this computer's files (docs/web.md).

#[cfg(not(target_family = "wasm"))]
pub mod access;
#[cfg(not(target_family = "wasm"))]
pub mod address;
#[cfg(not(target_family = "wasm"))]
pub mod automation;
#[cfg(not(target_family = "wasm"))]
pub mod discovery;
pub mod failure;
pub mod find;
#[cfg(not(target_family = "wasm"))]
pub mod host;
#[cfg(not(target_family = "wasm"))]
pub mod links;
#[cfg(not(target_family = "wasm"))]
pub mod navigation;
#[cfg(not(target_family = "wasm"))]
pub mod opening;
pub mod page;
pub mod profiles;
pub mod reopen;
#[cfg(not(target_family = "wasm"))]
pub mod servers;
#[cfg(not(target_family = "wasm"))]
pub mod session;
#[cfg(all(any(test, feature = "testing"), not(target_family = "wasm")))]
pub mod testing;
pub mod wheel;
