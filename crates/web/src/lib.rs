//! The boundary over which a page drives [`tern_state::State`] in the browser. A
//! page gives what happened with the time, and gets back what changed in its list,
//! what to ask the server and when to look again (docs/web.md, "The boundary").
//!
//! So far it has the form that pairs, the connection, the thread list and the conversation of
//! the thread on screen. All but `page` knows nothing of JavaScript, so its tests run on any system.

mod desk;
mod left;
mod list;
#[cfg(target_family = "wasm")]
mod page;
mod talk;
pub mod wire;

pub use desk::{Clock, Desk, words};
pub use talk::OffsetAt;
