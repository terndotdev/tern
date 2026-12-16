//! The work board's views and text: the wide board a right panel tab, a
//! floating card or a window of its own shows (`panel`), and the marks its
//! rows share (`marks`). The app hands it the rows and does what a click
//! asks.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod marks;
pub mod panel;
pub mod text;
