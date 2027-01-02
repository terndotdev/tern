//! The browser preview tab: a web page in the panel beside the
//! conversation, with its address bar, find bar and the local servers it
//! offers, over the platform's web view (`host`), the pages agents show in the
//! conversation (`pages`), what shows until a page does (`placeholder`), and
//! the setting of where web links open (`settings`).

mod data;
pub mod frame;
pub mod host;
pub mod pages;
pub mod panel;
pub mod placeholder;
pub mod prefs;
mod profiles;
pub mod render;
pub mod settings;
pub mod text;
